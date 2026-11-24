//! Test-only harness for the CAS wire paths (#605). Everything is hermetic:
//! tempdir-backed stores and in-memory paired Noise sessions, no sockets and
//! no real `~/.kervan`.

use super::cas::{
    decode_chunk, ArtifactChunkFrame, CasAck, CasServeHandler, CasStagingReceiver, CasStore,
    FetchArtifactRequest, CAS_CHUNK_SIZE,
};
use super::framing::{MeshFrame, MeshFrameType, CAS_STREAM_ID};
use super::identity::NodeIdentity;
use super::noise::{establish_in_memory_session_pair, NoiseSession};
use super::peers::{MeshPeer, PeerRegistry, TrustTier};
use super::router::{MeshStreamRouter, PeerConnection, PendingCas};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::sync::{mpsc, oneshot, RwLock};

pub(super) struct CasTestHarness {
    pub(super) tmp: tempfile::TempDir,
    pub(super) router: Arc<MeshStreamRouter>,
    pub(super) local: Arc<NoiseSession>,
    pub(super) remote: Arc<NoiseSession>,
    pub(super) outbound: mpsc::Receiver<MeshFrame>,
    pub(super) store: Arc<CasStore>,
    pub(super) peer_id: NodeIdentity,
}

impl CasTestHarness {
    pub(super) async fn new(allowed_projects: &[&str], pin: bool, max_bytes: usize) -> Self {
        let tmp = tempdir().expect("tempdir");
        let identity = NodeIdentity::generate(Some("serve-node".to_string()));
        let peer_id = NodeIdentity::generate(Some("fetch-peer".to_string()));
        let registry = Arc::new(RwLock::new(
            PeerRegistry::load_or_create(tmp.path().join("peers.json")).expect("registry"),
        ));
        if pin {
            registry
                .write()
                .await
                .pin_peer(pinned_peer(&peer_id, allowed_projects))
                .expect("pin");
        }
        let router = MeshStreamRouter::new(identity, registry, None, None);
        let store = Arc::new(CasStore::new(tmp.path().join("cas")).expect("cas store"));
        router
            .set_cas_leg(
                store.clone(),
                CasServeHandler::from_store(store.clone()),
                max_bytes,
            )
            .await;

        let (local, remote) = establish_in_memory_session_pair(&router.identity, &peer_id);
        let local = Arc::new(local);
        let (tx, outbound) = mpsc::channel(64);
        router
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                peer_id.node_id.clone(),
                PeerConnection {
                    session: local.clone(),
                    tx,
                    epoch: 1,
                },
            );
        Self {
            tmp,
            router,
            local,
            remote: Arc::new(remote),
            outbound,
            store,
            peer_id,
        }
    }

    /// Writes a blob into the attributed cache and returns its digest.
    pub(super) async fn publish(&self, project: &str, payload: &[u8]) -> String {
        let src = self.tmp.path().join("source.bin");
        std::fs::write(&src, payload).expect("write source");
        let sha = hex_digest(payload);
        self.store
            .write_file_verified(&sha, &src, CAS_CHUNK_SIZE * 8)
            .expect("store blob");
        self.store.attribute(&sha, project).await;
        sha
    }

    pub(super) fn fetch_frame(&self, urn: &str, sha: &str, offset: u64) -> MeshFrame {
        let req = FetchArtifactRequest {
            transfer_id: "tx-test".to_string(),
            urn: urn.to_string(),
            expected_sha256: sha.to_string(),
            start_offset: offset,
        };
        self.encrypted_frame(MeshFrameType::CasFetchRequest, &req)
    }

    pub(super) fn chunk_frame(&self, chunk: &ArtifactChunkFrame) -> MeshFrame {
        self.encrypted_frame(MeshFrameType::CasChunk, chunk)
    }

    pub(super) fn chunk_frame_for(
        &self,
        transfer_id: &str,
        urn: &str,
        offset: u64,
        data: &[u8],
        is_last: bool,
    ) -> MeshFrame {
        self.chunk_frame(&ArtifactChunkFrame {
            transfer_id: transfer_id.to_string(),
            urn: urn.to_string(),
            offset,
            is_last,
            data_base64: crate::mesh::cas::encode_chunk(data),
        })
    }

    pub(super) fn bad_base64_chunk_frame(&self, transfer_id: &str, urn: &str) -> MeshFrame {
        self.chunk_frame(&ArtifactChunkFrame {
            transfer_id: transfer_id.to_string(),
            urn: urn.to_string(),
            offset: 0,
            is_last: true,
            data_base64: "!!!not-base64!!!".to_string(),
        })
    }

    pub(super) async fn feed_chunk(&self, node_id: &str, frame: MeshFrame) {
        self.router
            .handle_cas_chunk(node_id, &self.local, frame)
            .await;
    }

    pub(super) fn pending_len(&self) -> usize {
        self.router
            .pending_cas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub(super) fn staging_path(&self, transfer_id: &str) -> PathBuf {
        self.router
            .pending_cas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(transfer_id)
            .expect("pending transfer")
            .staging
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .staging_path()
            .to_path_buf()
    }

    fn encrypted_frame<T: serde::Serialize>(&self, kind: MeshFrameType, value: &T) -> MeshFrame {
        let bytes = serde_json::to_vec(value).expect("serialize");
        MeshFrame::new(
            CAS_STREAM_ID,
            kind,
            self.remote.encrypt(&bytes).expect("encrypt"),
        )
    }

    /// Registers a pending receive transfer and returns the result channel.
    /// The negotiated tenant project is recorded for attribution (#644).
    pub(super) fn begin_transfer_for_project(
        &self,
        transfer_id: &str,
        expected_sha: &str,
        project: Option<&str>,
    ) -> oneshot::Receiver<Result<PathBuf, super::cas::CasTransferError>> {
        let staging = CasStagingReceiver::new(&self.store, expected_sha).expect("staging");
        let (tx, rx) = oneshot::channel();
        self.router
            .pending_cas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                transfer_id.to_string(),
                PendingCas {
                    tx,
                    node_id: self.peer_id.node_id.clone(),
                    store: self.store.clone(),
                    staging: Arc::new(std::sync::Mutex::new(staging)),
                    project: project.map(str::to_string),
                },
            );
        rx
    }

    pub(super) async fn next_frame(&mut self) -> MeshFrame {
        tokio::time::timeout(std::time::Duration::from_secs(2), self.outbound.recv())
            .await
            .expect("frame within timeout")
            .expect("router sent a frame")
    }

    pub(super) async fn next_ack(&mut self) -> CasAck {
        let frame = self.next_frame().await;
        assert_eq!(frame.frame_type, MeshFrameType::CasAck);
        self.decrypt(&frame.payload)
    }

    pub(super) async fn next_chunk(&mut self) -> ArtifactChunkFrame {
        let frame = self.next_frame().await;
        assert_eq!(frame.frame_type, MeshFrameType::CasChunk);
        self.decrypt(&frame.payload)
    }

    fn decrypt<T: serde::de::DeserializeOwned>(&self, payload: &[u8]) -> T {
        let plain = self.remote.decrypt(payload).expect("decrypt");
        serde_json::from_slice(&plain).expect("parse")
    }

    pub(super) fn decoded(&self, b64: &str) -> Vec<u8> {
        decode_chunk(b64).expect("decode chunk")
    }
}

pub(super) fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn pinned_peer(id: &NodeIdentity, projects: &[&str]) -> MeshPeer {
    MeshPeer {
        node_id: id.node_id.clone(),
        node_urn: id.node_urn.clone(),
        alias: id.alias.clone(),
        public_key_base64: id.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 1,
        last_seen_at: 1,
        pinned_at: 1,
        allowed_projects: projects.iter().map(|p| (*p).to_string()).collect(),
        last_seen_seq: 0,
    }
}

pub(super) fn urn(project: &str) -> String {
    format!("urn:kervan:artifact:{project}:blob")
}
