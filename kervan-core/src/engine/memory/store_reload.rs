//! Explicit reload of registered memory stores from disk (#1368).
//!
//! Reload is file-wins: the store's in-memory snapshot is replaced by what
//! `try_load_with_path` reads, with no merge. A failed read never clears the
//! in-memory entries or overwrites the degraded marker — a corrupt or
//! unreadable file must not erase the operator's memories, and a degraded
//! store stays degraded until a reload actually succeeds.

use tracing::warn;

use crate::engine::security::redact_secrets;

use super::store::{MemoryEntry, MemoryStore};
use super::MemoryStoreRegistry;

/// Outcome of reloading one registered store, mirroring `scm_memory_stats`
/// with the file path and degraded state instead of category counts.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StoreReloadOutcome {
    /// Store file path, passed through the existing IPC secret masking.
    pub path: String,
    /// Entries visible after the reload attempt (unchanged on failure).
    pub entries_loaded: usize,
    /// Whether the store is degraded after the reload attempt.
    pub degraded: bool,
    /// Read error when the reload failed; absent on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl MemoryStore {
    /// Re-read this store's file and swap its contents atomically under the
    /// persist lock. Returns the number of loaded entries, or the read error.
    ///
    /// The `persist` lock is taken first so a reload cannot interleave with an
    /// append or whole-file rewrite; pending trailing recall writes are
    /// invalidated so a queued write cannot republish the pre-reload snapshot.
    /// On failure, neither `entries` nor the degraded marker is touched.
    pub async fn reload_from_disk(&self) -> Result<usize, String> {
        let _persist = self.persist.lock().await;
        self.recall_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.last_recall_write.lock().await = None;
        if let Some(handle) = self.pending_recall_write.lock().await.take() {
            handle.abort();
        }
        let path = self.file_path.lock().await.clone();
        if path.as_os_str().is_empty() {
            // `no_root` store: there is no file to reload, and an empty path
            // would otherwise resolve a cwd-relative journal or memory file.
            return Err("no state root for memory reload".to_string());
        }
        let loaded_path = path.clone();
        let loaded = tokio::task::spawn_blocking(move || read_strict(&loaded_path))
            .await
            .map_err(|e| format!("Memory reload task failed: {e}"))?;
        match loaded {
            Ok(entries) => {
                let count = entries.len();
                *self.entries.lock().await = entries;
                self.set_degraded(None);
                tracing::info!(
                    "Reloaded {} long-term memories from {}",
                    count,
                    path.display()
                );
                Ok(count)
            }
            Err(e) => Err(format!("read failed: {e}")),
        }
    }
}

/// Strict reload read: replay a pending two-file journal (same as
/// `try_load_with_path`), then reject any malformed `memory.jsonl` line as
/// `InvalidData`. Startup's lenient `parse_entries` skips bad lines, but a
/// reload that silently truncated the file would clear in-memory memories and
/// let the next write republish the damaged file (#1368).
fn read_strict(path: &std::path::Path) -> std::io::Result<Vec<MemoryEntry>> {
    super::journal::recover_pending_journal(&super::journal::journal_path_for(path))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut entries = Vec::new();
    let mut seen_visible = std::collections::HashSet::new();
    for (line_no, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let mut entry: MemoryEntry = serde_json::from_str(line).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "corrupted memory entry at line {} in {}: {e}",
                    line_no + 1,
                    path.display()
                ),
            )
        })?;
        super::temporal::normalize_loaded_entry(&mut entry);
        // Same visible-row dedup as `parse_entries`: closed/archived history
        // must not suppress a revert, and reload must match startup counts.
        if seen_visible.contains(&entry.content) {
            warn!(
                "WARNING: duplicate memory entry at line {} in {} skipped",
                line_no,
                path.display()
            );
            continue;
        }
        if !entry.archived && super::temporal::is_open(&entry) {
            seen_visible.insert(entry.content.clone());
        }
        entries.push(entry);
    }
    Ok(entries)
}

impl MemoryStoreRegistry {
    /// Reload every live store (default + all registered project stores) from
    /// its own on-disk path, succeeding store by store.
    pub async fn reload_all(&self) -> Vec<StoreReloadOutcome> {
        let mut outcomes = Vec::with_capacity(self.all_stores().len());
        for store in self.all_stores() {
            let path = redact_secrets(&store.file_path().await.display().to_string());
            let (entries_loaded, error) = match store.reload_from_disk().await {
                Ok(count) => (count, None),
                Err(e) => (store.list().await.len(), Some(redact_secrets(&e))),
            };
            outcomes.push(StoreReloadOutcome {
                path,
                entries_loaded,
                degraded: store.degraded_reason().await.is_some(),
                error,
            });
        }
        outcomes
    }
}

/// True when every store reloaded cleanly and none remains degraded.
pub fn reload_succeeded(outcomes: &[StoreReloadOutcome]) -> bool {
    outcomes.iter().all(|o| o.error.is_none() && !o.degraded)
}

#[cfg(test)]
#[path = "store_reload_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "store_reload_corrupt_tests.rs"]
mod corrupt_tests;
