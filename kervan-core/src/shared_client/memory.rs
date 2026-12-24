use super::JSONRPC_APP_ERROR;
use std::path::Path;

use kervan_core::engine;
use kervan_core::engine::memory::store::MemoryError;
use kervan_core::engine::memory::{temporal, MemoryEntry};
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

pub(super) async fn scm_memory_list(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let store = shared.memory_stores.store_for(cwd);
    let temporal_enabled = store.decay_config().temporal_enabled;
    let entries = store.list().await;
    let entries = visible_memories(entries, temporal_enabled, &temporal::now_iso());
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({"memories": entries, "count": entries.len()}),
            )
            .await,
    );
}

pub(super) async fn scm_memory_add(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
    content: String,
    category: String,
) {
    let cat = engine::memory::parse_category(&category);
    let result = shared
        .memory_stores
        .store_for(cwd)
        .add(content, cat, "user".to_string())
        .await;
    let mut conn_guard = writer.lock().await;
    match result {
        Ok(outcome) => {
            // The store rejects credential/injection content and collapses
            // exact duplicates itself, so the response reflects its verdict.
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({"memory": outcome.entry, "created": outcome.created}),
                    )
                    .await,
            );
        }
        Err(e) => {
            kervan_core::log_lifecycle!(error, "ERROR: memory add failed: {}", e);
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Memory write failed: {}", e),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_memory_delete(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
    mem_id: String,
) {
    let result = shared.memory_stores.store_for(cwd).delete(&mem_id).await;
    let mut conn_guard = writer.lock().await;
    match result {
        Ok(deleted) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({"deleted": deleted}))
                    .await,
            );
        }
        Err(e) => {
            kervan_core::log_lifecycle!(error, "ERROR: memory delete failed: {}", e);
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Memory delete failed: {}", e),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_memory_clear(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let result = shared.memory_stores.store_for(cwd).clear().await;
    let mut conn_guard = writer.lock().await;
    match result {
        Ok(count) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({"cleared": count}))
                    .await,
            );
        }
        Err(e) => {
            kervan_core::log_lifecycle!(error, "ERROR: memory clear failed: {}", e);
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Memory clear failed: {}", e),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_memory_stats(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let stats = shared.memory_stores.store_for(cwd).stats().await;
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, serde_json::json!(stats)).await);
}

/// Entries the listing IPC may show (#1361): with temporal filtering
/// enabled, versions closed by a successor (`valid_until` in the past) are
/// hidden and only the active successor shows; disabled, the list is
/// byte-identical to the unfiltered store listing.
fn visible_memories(
    entries: Vec<MemoryEntry>,
    temporal_enabled: bool,
    now_iso: &str,
) -> Vec<MemoryEntry> {
    if !temporal_enabled {
        return entries;
    }
    entries
        .into_iter()
        .filter(|e| temporal::is_active(e, now_iso))
        .collect()
}

/// JSON-RPC verdict for a `memoryArchive` attempt: the response payload, or the
/// error message to send.
///
/// The store keeps three outcomes apart, and so must the reply (#667 review):
/// `Ok(Some)` archived the entry, `Ok(None)` means the id is genuinely absent,
/// and `Err(Degraded { .. })` means the whole-file rewrite was refused because
/// the store's last read of `memory.jsonl` failed — the memory may still be
/// sitting in that file, so answering "not found" would be a lie.
fn archive_reply(
    mem_id: &str,
    result: Result<Option<MemoryEntry>, MemoryError>,
) -> Result<serde_json::Value, String> {
    match result {
        Ok(Some(entry)) => Ok(serde_json::json!({"archived": entry})),
        Ok(None) => Err(format!("Memory not found: {}", mem_id)),
        Err(e @ MemoryError::Degraded { .. }) => Err(e.to_string()),
        Err(e) => Err(format!("Memory archive failed: {}", e)),
    }
}

pub(super) async fn scm_memory_archive(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
    mem_id: String,
) {
    let archived = shared
        .memory_stores
        .store_for(cwd)
        .archive_by_id(&mem_id, &shared.memory_archive)
        .await;
    let reply = archive_reply(&mem_id, archived);
    let mut conn_guard = writer.lock().await;
    match reply {
        Ok(payload) => {
            super::log_send(conn_guard.send_response(id, payload).await);
        }
        Err(message) => {
            kervan_core::log_lifecycle!(
                error,
                "ERROR: memory archive failed for {}: {}",
                mem_id,
                message
            );
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_APP_ERROR, message)
                    .await,
            );
        }
    }
}

pub(super) async fn scm_memory_restore(
    shared: &SharedState,
    cwd: &Path,
    writer: WriterRef<'_>,
    id: RequestId,
    mem_id: String,
) {
    let restored = shared
        .memory_stores
        .store_for(cwd)
        .restore_from_archive(&mem_id, &shared.memory_archive)
        .await;
    let mut conn_guard = writer.lock().await;
    match restored {
        Ok(Some(entry)) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({"restored": entry}))
                    .await,
            );
        }
        Ok(None) => {
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Archived memory not found: {}", mem_id),
                    )
                    .await,
            );
        }
        Err(e) => {
            kervan_core::log_lifecycle!(
                error,
                "ERROR: memory restore failed for {}: {}",
                mem_id,
                e
            );
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Memory restore failed: {e}"),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_memory_archive_list(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let archived = shared.memory_archive.list_archived().await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({"archived": archived, "count": archived.len()}),
            )
            .await,
    );
}

pub(super) async fn scm_memory_cleanup(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let result = shared.memory_cleanup.run_now().await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "archived_count": result.archived_count,
                    "deleted_count": result.deleted_count,
                    "timestamp": result.timestamp,
                    "duration_ms": result.duration_ms,
                }),
            )
            .await,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> MemoryEntry {
        MemoryEntry {
            id: "abcd1234".to_string(),
            content: "archived fact".to_string(),
            category: kervan_core::engine::memory::MemoryCategory::Fact,
            created_at: "2026-01-01T00:00:00+00:00".to_string(),
            source: "op".to_string(),
            importance: 0.5,
            recall_count: 0,
            last_recalled_at: None,
            archived: true,
            ..MemoryEntry::default()
        }
    }

    #[test]
    fn visible_memories_gates_closed_entries_on_temporal_enabled() {
        let now = "2026-06-01T12:00:00Z";
        let mut closed = entry();
        closed.id = "closed01".to_string();
        closed.archived = false;
        closed.content = "old cluster fact".to_string();
        closed.valid_until = Some("2020-01-01T00:00:00Z".to_string());
        let mut successor = entry();
        successor.id = "success1".to_string();
        successor.archived = false;
        successor.content = "new cluster fact".to_string();
        successor.supersedes = Some("closed01".to_string());
        let all = vec![closed, successor];

        // Disabled: byte-identical to the unfiltered listing.
        let unfiltered: Vec<String> = visible_memories(all.clone(), false, now)
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        let expected: Vec<String> = all
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        assert_eq!(unfiltered, expected);
        // Enabled: only the active successor shows.
        let visible = visible_memories(all, true, now);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, "success1");
    }

    #[test]
    fn archive_reply_keeps_degraded_apart_from_not_found() {
        let ok =
            archive_reply("abcd1234", Ok(Some(entry()))).expect("an archived entry is a success");
        assert_eq!(ok["archived"]["id"], "abcd1234");

        let absent =
            archive_reply("abcd1234", Ok(None)).expect_err("an absent id is an error reply");
        assert_eq!(absent, "Memory not found: abcd1234");

        // The refusal must reach the client as a degraded store, naming the file
        // it did not touch — never as "not found" (#667 review).
        let refusal = archive_reply(
            "abcd1234",
            Err(MemoryError::Degraded {
                reason: "read failed: Is a directory (os error 21)".to_string(),
                path: "/tmp/memory.jsonl".to_string(),
            }),
        )
        .expect_err("a degraded refusal is an error reply");
        assert!(refusal.contains("degraded"), "got {refusal:?}");
        assert!(refusal.contains("/tmp/memory.jsonl"), "got {refusal:?}");
        assert!(
            !refusal.contains("not found"),
            "a degraded refusal must not claim the memory is missing: {refusal:?}"
        );
    }
}
