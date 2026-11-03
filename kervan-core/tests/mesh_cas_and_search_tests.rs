// Hermetic Integration Tests for Plan 23E CAS deliverable transfer over
// Mesh Stream 0x06 (issue #114).
//
// Invariants:
// 1. Two nodes complete a SHA-256-verified chunked transfer over the live
//    Noise XX session multiplex (real TCP, framing, tenant check).
// 2. Bit-flipped chunks are rejected: the reassembled digest never matches the
//    expected SHA-256, the staging file is purged, and the cache stays empty.
// 3. Interrupted transfers resume from a partial staging file and still verify,
//    including a partial that already holds the complete artifact.
// 4. Oversize artifacts are refused before a single chunk leaves the sender.
// 5. Tenant boundaries fail closed: a peer not authorized for the project's
//    deliverable receives no bytes.

use kervan_core::config::MeshConfig;
use kervan_core::mesh::cas::{
    CasArtifactSource, CasServeHandler, CasStore, CAS_CHUNK_SIZE, CAS_MAX_TRANSFER_BYTES,
};
use kervan_core::mesh::identity::NodeIdentity;
use kervan_core::mesh::peers::{MeshPeer, TrustTier};
use kervan_core::mesh::{MeshStreamRouter, MeshTransportServer, PeerRegistry, WireScrubber};
use kervan_core::tools::builtins::remote_proxy::MetaToolRpcRequest;
use kervan_core::tools::trait_def::ExecutionLocality;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::RwLock;

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn pin_record(
    registry: &mut PeerRegistry,
    peer: &NodeIdentity,
    endpoint: Option<String>,
    allowed_projects: Vec<String>,
) {
    let record = MeshPeer {
        node_id: peer.node_id.clone(),
        node_urn: peer.node_urn.clone(),
        alias: peer.alias.clone(),
        public_key_base64: peer.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: endpoint.into_iter().collect(),
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects,
        last_seen_seq: 0,
    };
    registry.pin_peer(record).unwrap();
}

/// Builds a canned artifact source that always returns the same bytes.
fn canned_serve(bytes: Vec<u8>) -> Arc<CasServeHandler> {
    let source: CasArtifactSource = Arc::new(move |_urn, _sha| {
        let b = bytes.clone();
        Box::pin(async move { Some(b) })
    });
    CasServeHandler::new(source)
}

/// A connected caller/executor mesh pair with the CAS leg active on both nodes.
struct Pair {
    caller_router: Arc<MeshStreamRouter>,
    caller_store: Arc<CasStore>,
    executor_urn: String,
    _dirs: Vec<TempDir>,
}

async fn connected_pair(
    executor_serve: Vec<u8>,
    executor_max_bytes: usize,
    caller_allowed_projects: Vec<String>,
) -> Pair {
    let caller_id = NodeIdentity::generate(Some("cas-caller".to_string()));
    let executor_id = NodeIdentity::generate(Some("cas-executor".to_string()));

    // Executor node: pins the caller with the given tenant grants and serves
    // artifacts over Stream 0x06.
    let dir_e = TempDir::new().unwrap();
    let mut reg_e = PeerRegistry::load_or_create(dir_e.path().join("peers.json")).unwrap();
    pin_record(&mut reg_e, &caller_id, None, caller_allowed_projects);
    let store_e = Arc::new(CasStore::new(dir_e.path().join("cas")).unwrap());
    let router_e = MeshStreamRouter::new(
        executor_id.clone(),
        Arc::new(RwLock::new(reg_e.clone())),
        None,
        None,
    );
    router_e
        .set_cas_leg(
            store_e.clone(),
            canned_serve(executor_serve),
            executor_max_bytes,
        )
        .await;
    let server_e = MeshTransportServer::start(
        executor_id.clone(),
        reg_e,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        WireScrubber::new(&[]),
    )
    .await
    .unwrap();
    server_e.set_stream_router(router_e.clone()).await;

    // Caller node: pins the executor with its live endpoint.
    let dir_c = TempDir::new().unwrap();
    let mut reg_c = PeerRegistry::load_or_create(dir_c.path().join("peers.json")).unwrap();
    pin_record(
        &mut reg_c,
        &executor_id,
        Some(server_e.local_addr.to_string()),
        vec![],
    );
    let store_c = Arc::new(CasStore::new(dir_c.path().join("cas")).unwrap());
    let router_c = MeshStreamRouter::new(
        caller_id.clone(),
        Arc::new(RwLock::new(reg_c.clone())),
        None,
        None,
    );
    router_c
        .set_cas_leg(
            store_c.clone(),
            canned_serve(Vec::new()),
            CAS_MAX_TRANSFER_BYTES,
        )
        .await;
    let server_c = MeshTransportServer::start(
        caller_id.clone(),
        reg_c,
        &MeshConfig {
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        WireScrubber::new(&[]),
    )
    .await
    .unwrap();
    server_c.set_stream_router(router_c.clone()).await;

    // Settle the bidirectional connection (mirrors the federated-search E2E
    // pattern): the probe dial triggers the executor's attach of the caller,
    // confirming the executor→caller direction before any chunk is streamed.
    let probe = MetaToolRpcRequest {
        call_id: "cas-probe".to_string(),
        tool_name: "noop".to_string(),
        input: serde_json::json!({}),
        caller_node_urn: caller_id.node_urn.clone(),
        locality: ExecutionLocality::Local,
        timestamp: 0,
    };
    let _ = router_c
        .call_tool(&executor_id.node_urn, probe, Duration::from_secs(10))
        .await;

    Pair {
        caller_router: router_c,
        caller_store: store_c,
        executor_urn: executor_id.node_urn.clone(),
        _dirs: vec![dir_e, dir_c],
    }
}

const URN: &str = "urn:kervan:artifact:project-alpha:deliverable.bin";

#[tokio::test]
async fn test_cas_round_trip_two_nodes_hash_verified() {
    let artifact = vec![0x42u8; CAS_CHUNK_SIZE * 2 + 99];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    let result = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await;
    let path = result.expect("round-trip transfer succeeds");
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(
        pair.caller_store.contains(&sha),
        "verified artifact cached by sha256"
    );
}

#[tokio::test]
async fn test_cas_corrupted_chunk_rejected() {
    let artifact = vec![0x42u8; CAS_CHUNK_SIZE * 2 + 99];
    let sha = sha_hex(&artifact);

    // Sender serves bytes with a single bit/byte flipped: the digest of the
    // delivered content will not match the requested SHA-256.
    let mut corrupt = artifact.clone();
    corrupt[0] ^= 0xFF;
    assert_ne!(sha_hex(&corrupt), sha);

    let pair = connected_pair(
        corrupt,
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("bit-flipped chunk must be rejected");
    assert!(
        err.to_string().contains("checksum mismatch"),
        "error should report checksum mismatch, got: {err}"
    );
    assert!(
        !pair.caller_store.contains(&sha),
        "rejected transfer must not be cached"
    );
}

#[tokio::test]
async fn test_cas_resume_partial_transfer() {
    let artifact = vec![0x07u8; CAS_CHUNK_SIZE * 3 + 5];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    // Simulate an interrupted transfer: seed a partial staging file with the
    // first chunk already in place.
    let partial = pair.caller_store.staging_path("resume-partial");
    std::fs::write(&partial, &artifact[..CAS_CHUNK_SIZE]).unwrap();
    assert_eq!(partial.metadata().unwrap().len(), CAS_CHUNK_SIZE as u64);

    let result = pair
        .caller_router
        .fetch_artifact_resume(
            &pair.executor_urn,
            URN,
            &sha,
            pair.caller_store.clone(),
            CAS_CHUNK_SIZE as u64,
            &partial,
        )
        .await;
    let path = result.expect("resumed transfer completes");
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(pair.caller_store.contains(&sha));
}

#[tokio::test]
async fn test_cas_resume_at_eof_finalizes_without_hanging() {
    let artifact = vec![0x11u8; CAS_CHUNK_SIZE * 2 + 3];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-alpha".to_string()],
    )
    .await;

    // The partial already holds the complete artifact: the sender has no
    // chunk left to stream and must still send the final flag so the receiver
    // finalizes and verifies instead of waiting out the transfer timeout.
    let partial = pair.caller_store.staging_path("resume-at-eof");
    std::fs::write(&partial, &artifact).unwrap();

    let started = std::time::Instant::now();
    let result = pair
        .caller_router
        .fetch_artifact_resume(
            &pair.executor_urn,
            URN,
            &sha,
            pair.caller_store.clone(),
            artifact.len() as u64,
            &partial,
        )
        .await;
    let path = result.expect("resume-at-EOF completes with the final flag");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "no timeout wait"
    );
    assert_eq!(std::fs::read(&path).unwrap(), artifact);
    assert!(pair.caller_store.contains(&sha));
}

#[tokio::test]
async fn test_cas_oversize_rejected() {
    // A small cap forces the sender to refuse before streaming.
    let cap: usize = 1024;
    let artifact = vec![0u8; 5000];
    let sha = sha_hex(&artifact);

    let pair = connected_pair(artifact.clone(), cap, vec!["project-alpha".to_string()]).await;

    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("oversize artifact must be refused");
    assert!(
        err.to_string().contains("exceeds CAS cap"),
        "error should report oversize, got: {err}"
    );
    assert!(!pair.caller_store.contains(&sha));
}

#[tokio::test]
async fn test_cas_unauthorized_project_rejected() {
    let artifact = vec![0x9au8; CAS_CHUNK_SIZE + 7];
    let sha = sha_hex(&artifact);

    // Executor pins the caller for a DIFFERENT project than the artifact's.
    let pair = connected_pair(
        artifact.clone(),
        CAS_MAX_TRANSFER_BYTES,
        vec!["project-other".to_string()],
    )
    .await;

    let err = pair
        .caller_router
        .fetch_artifact(&pair.executor_urn, URN, &sha, pair.caller_store.clone())
        .await
        .expect_err("unauthorized project must be refused");
    assert!(
        err.to_string().contains("not authorized"),
        "error should report tenant refusal, got: {err}"
    );
    assert!(!pair.caller_store.contains(&sha));
}
