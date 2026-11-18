use super::cas::{
    encode_chunk, peer_allows_all_projects, peer_allows_urn, ArtifactChunkFrame,
    FetchArtifactRequest, CAS_CHUNK_SIZE,
};
use super::framing::{MeshFrame, MeshFrameType, CAS_STREAM_ID};
use super::noise::NoiseSession;
use super::router::MeshStreamRouter;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

impl MeshStreamRouter {
    /// Serves an inbound `CasFetchRequest` (#447, #448): verifies peer pinning,
    /// project authorization, and attribution, then streams chunks from disk.
    pub(super) async fn handle_cas_fetch(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(serve) = self.cas_serve.read().await.clone() else {
            return;
        };
        let max_bytes = *self.cas_max_bytes.read().await;
        let Some(req) = Self::decrypt_and_parse::<FetchArtifactRequest>(
            session,
            &frame.payload,
            node_id,
            "FetchArtifactRequest",
        ) else {
            return;
        };
        let Some(peer) = self.registry.read().await.get_peer(node_id).cloned() else {
            eprintln!(
                "[mesh-router] Dropping CAS fetch from unpinned peer '{node_id}' (tenant boundary, fail-closed)"
            );
            self.send_cas_ack(node_id, &req, false, Some("unpinned peer".to_string()))
                .await;
            return;
        };
        if !peer_allows_urn(&peer, &req.urn) {
            self.send_cas_ack(
                node_id,
                &req,
                false,
                Some(format!("unauthorized project for '{}'", req.urn)),
            )
            .await;
            return;
        }
        let allow_unattributed = peer_allows_all_projects(&peer);
        let Some(blob_path) = serve
            .resolve(&req.urn, &req.expected_sha256, allow_unattributed)
            .await
        else {
            self.send_cas_ack(
                node_id,
                &req,
                false,
                Some(format!(
                    "artifact '{}' not found or not attributed to this project",
                    req.urn
                )),
            )
            .await;
            return;
        };
        let mut blob = match tokio::fs::File::open(&blob_path).await {
            Ok(f) => f,
            Err(e) => {
                self.send_cas_ack(
                    node_id,
                    &req,
                    false,
                    Some(format!("artifact read failed: {e}")),
                )
                .await;
                return;
            }
        };
        let total = match blob.metadata().await {
            Ok(m) => m.len(),
            Err(e) => {
                self.send_cas_ack(
                    node_id,
                    &req,
                    false,
                    Some(format!("artifact stat failed: {e}")),
                )
                .await;
                return;
            }
        };
        if total > max_bytes as u64 {
            self.send_cas_ack(
                node_id,
                &req,
                false,
                Some(format!("artifact exceeds {} byte cap", max_bytes)),
            )
            .await;
            return;
        }
        let mut offset = req.start_offset.min(total);
        if offset > 0 && blob.seek(std::io::SeekFrom::Start(offset)).await.is_err() {
            self.send_cas_ack(node_id, &req, false, Some("resume seek failed".to_string()))
                .await;
            return;
        }
        let mut buf = vec![0u8; CAS_CHUNK_SIZE];
        loop {
            let n = match blob.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => {
                    self.send_cas_ack(
                        node_id,
                        &req,
                        false,
                        Some(format!("artifact stream failed: {e}")),
                    )
                    .await;
                    return;
                }
            };
            let is_last = n == 0 || offset + n as u64 >= total;
            let frame_payload = ArtifactChunkFrame {
                transfer_id: req.transfer_id.clone(),
                urn: req.urn.clone(),
                offset,
                is_last,
                data_base64: if n == 0 {
                    String::new()
                } else {
                    encode_chunk(&buf[..n])
                },
            };
            let Ok(serialized) = serde_json::to_vec(&frame_payload) else {
                self.send_cas_ack(
                    node_id,
                    &req,
                    false,
                    Some("chunk serialization failed".to_string()),
                )
                .await;
                return;
            };
            if self
                .send_encrypted(node_id, CAS_STREAM_ID, MeshFrameType::CasChunk, &serialized)
                .await
                .is_err()
            {
                return;
            }
            offset += n as u64;
            if is_last {
                break;
            }
        }
    }
}
