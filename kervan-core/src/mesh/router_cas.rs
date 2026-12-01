use super::cas::{
    encode_chunk, peer_allows_all_projects, peer_allows_urn, ArtifactChunkFrame,
    FetchArtifactRequest, CAS_CHUNK_SIZE,
};
use super::framing::{MeshFrameType, CAS_STREAM_ID};
use super::router::MeshStreamRouter;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

impl MeshStreamRouter {
    /// Serves an inbound `CasFetchRequest` (#447, #448): verifies peer pinning,
    /// project authorization, and attribution, then streams chunks from disk.
    /// Expects plaintext already decrypted inline on the reader task (#746).
    pub(super) async fn handle_cas_fetch(self: &Arc<Self>, node_id: &str, plaintext: Vec<u8>) {
        let Some(serve) = self.cas_serve.read().await.clone() else {
            return;
        };
        let max_bytes = *self.cas_max_bytes.read().await;
        let Some(req) = Self::parse_plaintext::<FetchArtifactRequest>(
            &plaintext,
            node_id,
            "FetchArtifactRequest",
        ) else {
            return;
        };
        let Some(peer) = self.registry.read().await.get_peer(node_id).cloned() else {
            crate::log_lifecycle!(
                warn,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::cas::sha256_file_streaming;
    use crate::mesh::cas_test_support::{hex_digest, urn, CasTestHarness};

    #[tokio::test]
    async fn unpinned_peer_fetch_is_nacked_and_no_chunk_is_sent() {
        let mut h = CasTestHarness::new(&[], false, CAS_CHUNK_SIZE * 8).await;
        let sha = h.publish("proj-a", b"secret").await;

        let frame = h.fetch_frame(&urn("proj-a"), &sha, 0);
        let plain = h.local.decrypt(&frame.payload).expect("decrypt");
        h.router.handle_cas_fetch(&h.peer_id.node_id, plain).await;

        let ack = h.next_ack().await;
        assert!(!ack.ok);
        assert_eq!(ack.transfer_id, "tx-test");
        assert!(
            ack.reason
                .as_deref()
                .is_some_and(|r| r.contains("unpinned")),
            "{ack:?}"
        );
        assert!(
            h.outbound.try_recv().is_err(),
            "no chunk may follow a refusal"
        );
    }

    #[tokio::test]
    async fn project_scoped_peer_cannot_fetch_another_projects_artifact() {
        let mut h = CasTestHarness::new(&["proj-a"], true, CAS_CHUNK_SIZE * 8).await;
        let sha = h.publish("proj-b", b"other project bytes").await;

        let frame = h.fetch_frame(&urn("proj-b"), &sha, 0);
        let plain = h.local.decrypt(&frame.payload).expect("decrypt");
        h.router.handle_cas_fetch(&h.peer_id.node_id, plain).await;

        let ack = h.next_ack().await;
        assert!(!ack.ok);
        assert!(
            ack.reason
                .as_deref()
                .is_some_and(|r| r.contains("unauthorized project")),
            "{ack:?}"
        );
        assert!(h.outbound.try_recv().is_err());
    }

    #[tokio::test]
    async fn authorized_peer_receives_contiguous_chunks() {
        let mut h = CasTestHarness::new(&["proj-a"], true, CAS_CHUNK_SIZE * 8).await;
        let payload = vec![0x5Au8; CAS_CHUNK_SIZE + 11];
        let sha = h.publish("proj-a", &payload).await;

        let frame = h.fetch_frame(&urn("proj-a"), &sha, 0);
        let plain = h.local.decrypt(&frame.payload).expect("decrypt");
        h.router.handle_cas_fetch(&h.peer_id.node_id, plain).await;

        let first = h.next_chunk().await;
        assert_eq!(first.offset, 0);
        assert!(!first.is_last);
        assert_eq!(h.decoded(&first.data_base64), &payload[..CAS_CHUNK_SIZE]);
        let last = h.next_chunk().await;
        assert_eq!(last.offset, CAS_CHUNK_SIZE as u64);
        assert!(last.is_last);
        assert_eq!(h.decoded(&last.data_base64), &payload[CAS_CHUNK_SIZE..]);
        assert!(h.outbound.try_recv().is_err(), "stream ends after is_last");
    }

    #[tokio::test]
    async fn resume_offset_is_honoured() {
        let mut h = CasTestHarness::new(&["proj-a"], true, CAS_CHUNK_SIZE * 8).await;
        let payload = b"resume from here".to_vec();
        let sha = h.publish("proj-a", &payload).await;

        let frame = h.fetch_frame(&urn("proj-a"), &sha, 5);
        let plain = h.local.decrypt(&frame.payload).expect("decrypt");
        h.router.handle_cas_fetch(&h.peer_id.node_id, plain).await;

        let chunk = h.next_chunk().await;
        assert_eq!(chunk.offset, 5);
        assert!(chunk.is_last);
        assert_eq!(h.decoded(&chunk.data_base64), &payload[5..]);
        assert_eq!(
            sha256_file_streaming(&h.store.cache_path(&sha))
                .await
                .expect("hash"),
            sha
        );
    }

    #[tokio::test]
    async fn oversized_artifact_is_refused_by_the_serve_cap() {
        let mut h = CasTestHarness::new(&["proj-a"], true, 8).await;
        let sha = h.publish("proj-a", &[7u8; 64]).await;

        let frame = h.fetch_frame(&urn("proj-a"), &sha, 0);
        let plain = h.local.decrypt(&frame.payload).expect("decrypt");
        h.router.handle_cas_fetch(&h.peer_id.node_id, plain).await;

        let ack = h.next_ack().await;
        assert!(!ack.ok);
        assert!(
            ack.reason.as_deref().is_some_and(|r| r.contains("cap")),
            "{ack:?}"
        );
    }

    #[test]
    fn chunk_encoding_round_trips_binary_payload() {
        let payload = vec![0u8, 1, 127, 128, 255];
        assert_eq!(hex_digest(&payload).len(), 64);
        let encoded = encode_chunk(&payload);
        assert_eq!(
            crate::mesh::cas::decode_chunk(&encoded).expect("decode"),
            payload
        );
    }
}
