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
