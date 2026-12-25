//! Persist primitives shared by the memory write paths (#1362):
//! single-line append, supersede snapshot-rewrite, legacy in-place
//! update, and the audit-trail sink. Callers hold the `persist`
//! lock and no entries/file-path guard.

use std::sync::atomic::Ordering;

use tracing::{error, warn};

use super::audit::{append_audit, MemoryAuditRecord};
use super::store::{AddOutcome, MemoryCategory, MemoryEntry, MemoryError};
use super::temporal::{close_entry, link_successor};
use super::write::{normalize_topic_key, WriteOutcomeKind};

impl super::store::MemoryStore {
    /// Append `entry` as one line, rolling the in-memory push back
    /// on failure. Caller holds `persist`; no entries guard held.
    pub(super) async fn persist_append(
        &self,
        entry: MemoryEntry,
    ) -> Result<AddOutcome, MemoryError> {
        let serialized_line = serde_json::to_string(&entry)?;
        {
            let mut entries = self.entries.lock().await;
            entries.push(entry.clone());
        }
        let fp = self.file_path.lock().await.clone();
        let write_res = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&fp)
                .await?;
            f.write_all(format!("{}\n", serialized_line).as_bytes())
                .await?;
            f.flush().await?;
            super::store::ensure_private_perms_async(&fp).await;
            Ok::<(), MemoryError>(())
        }
        .await;
        match write_res {
            Ok(()) => Ok(AddOutcome {
                entry,
                created: true,
                kind: WriteOutcomeKind::Created,
            }),
            Err(e) => {
                // No ghost entry: a failed append must not leave an
                // entry that exists only in memory (#750).
                let mut entries = self.entries.lock().await;
                if let Some(pos) = entries.iter().rposition(|x| x.id == entry.id) {
                    entries.remove(pos);
                }
                error!("ERROR: memory append failed for entry {}: {}", entry.id, e);
                Err(e)
            }
        }
    }

    /// Append `new_entry` as successor of every `predecessor_ids`
    /// entry, closing each at the same instant, published by one
    /// whole-file rewrite. On failure the exact pre-write snapshot
    /// is restored: old-active or new-active, never both (#1362).
    /// Caller holds `persist`; no guard held.
    pub(super) async fn persist_supersede(
        &self,
        mut new_entry: MemoryEntry,
        predecessor_ids: &[String],
    ) -> Result<AddOutcome, MemoryError> {
        let now_iso = chrono::Utc::now().to_rfc3339();
        // `supersedes` holds a single id, so with several predecessors
        // (e.g. manual appends left two active versions) only the last
        // is linked back; every predecessor is still closed with
        // `superseded_by` pointing at the successor.
        if let Some(last) = predecessor_ids.last() {
            link_successor(&mut new_entry, last);
        }
        let (pre, snapshot) = {
            let mut entries = self.entries.lock().await;
            let pre = entries.clone();
            for pred in predecessor_ids {
                if let Some(slot) = entries.iter_mut().find(|x| &x.id == pred) {
                    close_entry(slot, &new_entry.id, &now_iso);
                }
            }
            entries.push(new_entry.clone());
            let snapshot = entries.clone();
            (pre, snapshot)
        };
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
            *self.entries.lock().await = pre;
            error!("ERROR: memory supersede rewrite failed: {}", e);
            return Err(e);
        }
        Ok(AddOutcome {
            entry: new_entry,
            created: true,
            kind: WriteOutcomeKind::Superseded,
        })
    }

    /// Legacy in-place update (content, importance, recall bump)
    /// with snapshot rollback. Caller holds `persist`; no guard held.
    pub(super) async fn persist_in_place(
        &self,
        entry_id: &str,
        content: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        let (prev_entry, snapshot, updated_entry) = {
            let mut entries = self.entries.lock().await;
            let Some(slot) = entries.iter_mut().find(|x| x.id == entry_id) else {
                return Err(MemoryError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("memory entry {entry_id} vanished before in-place update"),
                )));
            };
            let prev_entry = slot.clone();
            slot.content = content;
            slot.importance = importance.clamp(0.0, 1.0);
            slot.last_recalled_at = Some(chrono::Utc::now().to_rfc3339());
            slot.recall_count = slot.recall_count.saturating_add(1);
            let updated_entry = slot.clone();
            let snapshot = entries.clone();
            (prev_entry, snapshot, updated_entry)
        };
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
            let mut entries = self.entries.lock().await;
            if let Some(slot) = entries.iter_mut().find(|x| x.id == prev_entry.id) {
                *slot = prev_entry;
            }
            error!("ERROR: memory in-place update rewrite failed: {}", e);
            return Err(e);
        }
        Ok(AddOutcome {
            entry: updated_entry,
            created: false,
            kind: WriteOutcomeKind::Updated,
        })
    }

    /// Record one write outcome in the audit trail (best-effort:
    /// never fails the write). Callers must not hold the entries
    /// guard (lock order).
    pub(super) async fn audit(
        &self,
        outcome: WriteOutcomeKind,
        entry_id: Option<String>,
        topic_key: Option<String>,
        source: &str,
        category: &MemoryCategory,
    ) {
        let record = MemoryAuditRecord::new(
            outcome,
            entry_id,
            normalize_topic_key(topic_key),
            source,
            category,
        );
        let fp = self.file_path.lock().await.clone();
        append_audit(&self.audit_lock, &fp, &record).await;
    }

    /// Log the `assist`-without-`temporal_enabled` degradation once
    /// per store, not per write (#1362).
    pub(super) fn log_assist_degraded_once(&self) {
        if !self.assist_degrade_logged.swap(true, Ordering::Relaxed) {
            warn!(
                "memory.write_policy=assist requires memory.temporal_enabled; \
                 topic writes degrade to manual until temporal filtering is enabled"
            );
        }
    }
}
