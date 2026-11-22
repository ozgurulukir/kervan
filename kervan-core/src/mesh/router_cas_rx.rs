use super::cas::{
    decode_chunk, extract_project_from_urn, ArtifactChunkFrame, CasTransferError, ChunkOutcome,
};
use super::framing::MeshFrame;
use super::noise::NoiseSession;
use super::router::MeshStreamRouter;
use std::sync::Arc;

impl MeshStreamRouter {
    /// Reassembles an inbound `CasChunk` for a pending transfer.
    pub(super) async fn handle_cas_chunk(
        self: &Arc<Self>,
        node_id: &str,
        session: &Arc<NoiseSession>,
        frame: MeshFrame,
    ) {
        let Some(chunk) = Self::decrypt_and_parse::<ArtifactChunkFrame>(
            session,
            &frame.payload,
            node_id,
            "ArtifactChunkFrame",
        ) else {
            return;
        };

        let (staging, store, expected_sha) = {
            let pending = self.pending_cas.lock().unwrap_or_else(|e| e.into_inner());
            let entry = match pending.get(&chunk.transfer_id) {
                Some(e) if e.node_id == node_id => e,
                _ => return,
            };
            let expected = entry
                .staging
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .expected_sha256()
                .to_string();
            (entry.staging.clone(), entry.store.clone(), expected)
        };

        let data = match decode_chunk(&chunk.data_base64) {
            Ok(d) => d,
            Err(_) => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::Internal("invalid chunk encoding".to_string()),
                )
                .await;
                return;
            }
        };

        let received = staging.lock().unwrap_or_else(|e| e.into_inner()).received();
        let max_bytes = *self.cas_max_bytes.read().await;
        if received + data.len() as u64 > max_bytes as u64 {
            self.fail_pending(
                &chunk.transfer_id,
                node_id,
                CasTransferError::Oversize {
                    size: received + data.len() as u64,
                    cap: max_bytes,
                },
            )
            .await;
            return;
        }

        let outcome = {
            let staging = staging.clone();
            let offset = chunk.offset;
            let is_last = chunk.is_last;
            tokio::task::spawn_blocking(move || {
                staging
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .write_chunk(offset, &data, is_last)
            })
            .await
        };
        let outcome = match outcome {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::Internal(e.to_string()),
                )
                .await;
                return;
            }
            Err(e) => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::Internal(e.to_string()),
                )
                .await;
                return;
            }
        };

        match outcome {
            ChunkOutcome::More => {}
            ChunkOutcome::Complete { digest } => {
                let taken = self
                    .pending_cas
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&chunk.transfer_id);
                if let Some(entry) = taken {
                    let committed = staging
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .commit(&store);
                    match committed {
                        Ok(path) => {
                            if let Some(project) = extract_project_from_urn(&chunk.urn) {
                                store.attribute(&digest, &project).await;
                            } else {
                                eprintln!(
                                    "[mesh-router] [warn] committed CAS blob '{digest}' with malformed URN '{}' — left unattributed (fail-closed)",
                                    chunk.urn
                                );
                            }
                            let _ = entry.tx.send(Ok(path));
                            self.send_cas_ack_to(node_id, &chunk, true, Some(digest), None)
                                .await;
                        }
                        Err(e) => {
                            staging.lock().unwrap_or_else(|e| e.into_inner()).purge();
                            let _ = entry
                                .tx
                                .send(Err(CasTransferError::Internal(e.to_string())));
                            self.send_cas_ack_to(
                                node_id,
                                &chunk,
                                false,
                                None,
                                Some("promotion failed".to_string()),
                            )
                            .await;
                        }
                    }
                }
            }
            ChunkOutcome::ChecksumMismatch { digest } => {
                self.fail_pending(
                    &chunk.transfer_id,
                    node_id,
                    CasTransferError::ChecksumMismatch {
                        expected: expected_sha,
                        actual: digest,
                    },
                )
                .await;
            }
        }
    }

    /// Removes a pending CAS transfer, purges its staging file, and resolves the awaiting caller.
    pub(super) async fn fail_pending(
        &self,
        transfer_id: &str,
        _node_id: &str,
        err: CasTransferError,
    ) {
        let taken = self
            .pending_cas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(transfer_id);
        if let Some(entry) = taken {
            entry
                .staging
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .purge();
            let _ = entry.tx.send(Err(err));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::cas_test_support::{hex_digest, urn, CasTestHarness};

    #[tokio::test]
    async fn chunk_from_another_node_is_dropped_fail_closed() {
        let h = CasTestHarness::new(&["proj-a"], true, 1024).await;
        let sha = hex_digest(b"payload");
        let rx = h.begin_transfer("tx-1", &sha);

        h.feed_chunk(
            "imposter-node",
            h.chunk_frame_for("tx-1", &urn("proj-a"), 0, b"payload", true),
        )
        .await;

        assert!(
            rx.is_empty(),
            "a different node must not write into this transfer"
        );
        assert_eq!(h.pending_len(), 1);
        assert!(h.outbound.is_empty());
    }

    #[tokio::test]
    async fn invalid_base64_fails_the_pending_transfer() {
        let h = CasTestHarness::new(&["proj-a"], true, 1024).await;
        let sha = hex_digest(b"payload");
        let rx = h.begin_transfer("tx-2", &sha);
        let bad = h.bad_base64_chunk_frame("tx-2", &urn("proj-a"));

        h.feed_chunk(&h.peer_id.node_id, bad).await;

        let err = rx.await.expect("result sent").expect_err("transfer failed");
        assert!(err.to_string().contains("encoding"), "{err}");
        assert_eq!(h.pending_len(), 0);
    }

    #[tokio::test]
    async fn contiguous_chunks_commit_verify_attribute_and_ack() {
        let mut h = CasTestHarness::new(&["proj-a"], true, 1024).await;
        let payload = b"streamed artifact".to_vec();
        let sha = hex_digest(&payload);
        let rx = h.begin_transfer("tx-3", &sha);

        h.feed_chunk(
            &h.peer_id.node_id,
            h.chunk_frame_for("tx-3", &urn("proj-a"), 0, &payload[..8], false),
        )
        .await;
        assert!(
            rx.is_empty(),
            "intermediate chunk must not resolve the transfer"
        );
        h.feed_chunk(
            &h.peer_id.node_id,
            h.chunk_frame_for("tx-3", &urn("proj-a"), 8, &payload[8..], true),
        )
        .await;

        let path = rx.await.expect("result sent").expect("verified transfer");
        assert_eq!(std::fs::read(&path).expect("committed bytes"), payload);
        assert!(h.store.is_attributed(&sha, "proj-a"));
        let ack = h.next_ack().await;
        assert!(ack.ok);
        assert_eq!(ack.sha256, sha);
        assert_eq!(ack.transfer_id, "tx-3");
        assert_eq!(h.pending_len(), 0);
    }

    #[tokio::test]
    async fn chunk_past_the_cap_fails_with_oversize() {
        let h = CasTestHarness::new(&["proj-a"], true, 4).await;
        let sha = hex_digest(b"12345678");
        let rx = h.begin_transfer("tx-4", &sha);

        h.feed_chunk(
            &h.peer_id.node_id,
            h.chunk_frame_for("tx-4", &urn("proj-a"), 0, b"12345678", true),
        )
        .await;

        let err = rx.await.expect("result sent").expect_err("cap enforced");
        assert!(
            matches!(err, CasTransferError::Oversize { size: 8, cap: 4 }),
            "{err}"
        );
    }

    #[tokio::test]
    async fn checksum_mismatch_fails_closed_and_purges_staging() {
        let h = CasTestHarness::new(&["proj-a"], true, 1024).await;
        let wrong_sha = hex_digest(b"different bytes");
        let rx = h.begin_transfer("tx-5", &wrong_sha);
        let staging_path = h.staging_path("tx-5");

        h.feed_chunk(
            &h.peer_id.node_id,
            h.chunk_frame_for("tx-5", &urn("proj-a"), 0, b"payload", true),
        )
        .await;

        let err = rx.await.expect("result sent").expect_err("digest mismatch");
        assert!(
            matches!(err, CasTransferError::ChecksumMismatch { .. }),
            "{err}"
        );
        assert!(!staging_path.exists(), "staging file purged on mismatch");
        assert_eq!(h.pending_len(), 0);
    }
}
