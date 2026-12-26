//! Atomic snapshot-rewrite seam for the deterministic consolidation pass
//! (#1365). No direct file writes live in `consolidation.rs`: this store
//! method owns the persist lock, degraded-store refusal and rollback,
//! matching `store_persist.rs`. Consolidation never changes entry content,
//! only validity/link fields, so `validate_memory_content` needs no re-run.

use super::consolidation::ConsolidationDelta;
use super::store::{MemoryEntry, MemoryError};

impl super::store::MemoryStore {
    /// Apply a pure mutation to the in-memory entry vector and publish it
    /// with one atomic whole-file rewrite. Caller holds no lock: `persist` is
    /// taken first, then `entries` briefly and released before disk I/O.
    /// A no-op delta never touches disk; a failed rewrite restores the exact
    /// pre-pass snapshot. On a degraded store this refuses with
    /// `MemoryError::Degraded` without mutating anything. `report` is a
    /// read-only pass (report-only near-duplicate counting) run on the final
    /// snapshot after both locks are released.
    pub(super) async fn apply_consolidation<F, R>(
        &self,
        mutate: F,
        report: R,
    ) -> Result<ConsolidationDelta, MemoryError>
    where
        F: FnOnce(&mut Vec<MemoryEntry>) -> ConsolidationDelta,
        R: FnOnce(&[MemoryEntry]) -> usize,
    {
        let (snapshot, mut delta) = {
            let _persist = self.persist.lock().await;
            self.refuse_degraded_rewrite().await?;
            let (pre, snapshot, delta) = {
                let mut entries = self.entries.lock().await;
                let pre = entries.clone();
                let delta = mutate(&mut entries);
                if delta.is_noop() {
                    let snapshot = pre.clone();
                    *entries = pre;
                    (None, snapshot, delta)
                } else {
                    (Some(pre), entries.clone(), delta)
                }
            };
            if let Some(pre) = pre {
                let fp = self.file_path.lock().await.clone();
                if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
                    *self.entries.lock().await = pre;
                    return Err(e);
                }
            }
            (snapshot, delta)
        };
        delta.clusters_found = report(&snapshot);
        Ok(delta)
    }
}
