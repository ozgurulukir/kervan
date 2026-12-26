//! Deterministic periodic consolidation pass for memory topics, chains and
//! near-duplicates (#1365).
//!
//! Runs on its own cadence inside `cleanup.rs`, gated by
//! `DecayConfig::consolidation_interval_hours` (`0` = disabled), with no model
//! calls and no content changes:
//!
//! 1. Duplicate-topic compaction: identical-content actives under one
//!    `(topic_key, category)` → keep the newest, close the rest with chain links.
//! 2. Multi-active repair: differing actives under one topic → keep the latest
//!    `valid_from`, close the rest with chain links.
//! 3. Chain integrity: clear dangling `superseded_by` / `supersedes` pointers.
//! 4. Near-duplicate detection (report-only): cluster same-category actives by
//!    `query_terms` Jaccard >= [`NEAR_DUPLICATE_JACCARD_THRESHOLD`]; v1 only
//!    counts and logs, never closes on similarity alone.
//!
//! All mutations go through [`MemoryStore::apply_consolidation`] (persist lock,
//! degraded-store refusal, snapshot rollback); this module writes no files.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use tracing::{info, warn};

use super::clusters::count_near_duplicate_clusters;
pub use super::clusters::NEAR_DUPLICATE_JACCARD_THRESHOLD;
use super::store::{MemoryEntry, MemoryError, MemoryStore};
use super::temporal::{
    close_entry, derive_topic_key, effective_valid_from, is_active, link_successor,
};

/// Counts produced by one consolidation pass over one store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsolidationDelta {
    /// Active entries closed by topic compaction / multi-active repair.
    pub entries_closed: usize,
    /// Dangling chain pointers cleared.
    pub links_repaired: usize,
    /// Near-duplicate clusters of size >= 2 (report-only).
    pub clusters_found: usize,
}

impl ConsolidationDelta {
    /// Whether the pass changed any entry. Report-only clusters do not count.
    pub fn is_noop(&self) -> bool {
        self.entries_closed == 0 && self.links_repaired == 0
    }
}

/// Aggregate counts across all stores in one scheduled pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsolidationSummary {
    pub stores_processed: usize,
    pub stores_skipped: usize,
    pub entries_closed: usize,
    pub links_repaired: usize,
    pub clusters_found: usize,
}

/// Effective topic of an entry: the stored `topic_key`, falling back to the
/// topic derived from a structured `source` for legacy rows.
fn topic_key_of(entry: &MemoryEntry) -> Option<String> {
    entry
        .topic_key
        .clone()
        .filter(|t| !t.is_empty())
        .or_else(|| derive_topic_key(&entry.source))
}

/// Recency by parsed RFC3339 instant (not string order), then raw string and
/// line order; unparseable timestamps sort below parseable ones.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct RecencyKey<'a> {
    instant: Option<chrono::DateTime<chrono::Utc>>,
    raw: &'a str,
    line: usize,
}

fn recency_key(entry: &MemoryEntry, line: usize) -> RecencyKey<'_> {
    let raw = effective_valid_from(entry);
    RecencyKey {
        instant: chrono::DateTime::parse_from_rfc3339(raw)
            .ok()
            .map(|dt| dt.with_timezone(&chrono::Utc)),
        raw,
        line,
    }
}

/// Compact duplicate-content and multi-active groups under one
/// `(topic_key, category)`. Both cases keep the newest active by `valid_from`
/// and close the rest with `superseded_by` chain links. Returns the number of
/// entries closed.
fn compact_topic_groups(entries: &mut [MemoryEntry], now_iso: &str) -> usize {
    let mut groups: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        // A legacy row naming a successor is closed in chain terms even without
        // `valid_until`; leave it to chain repair rather than rewriting it.
        if entry.archived || entry.superseded_by.is_some() || !is_active(entry, now_iso) {
            continue;
        }
        if let Some(topic) = topic_key_of(entry) {
            groups
                .entry((topic, entry.category.to_string()))
                .or_default()
                .push(idx);
        }
    }

    let mut closed = 0;
    for indices in groups.values() {
        if indices.len() < 2 {
            continue;
        }
        let kept = *indices
            .iter()
            .max_by_key(|&&i| recency_key(&entries[i], i))
            .expect("group has at least two indices");
        let mut predecessors: Vec<usize> = indices.iter().copied().filter(|&i| i != kept).collect();
        predecessors.sort_by_key(|&i| recency_key(&entries[i], i));
        let predecessor_id = predecessors.last().map(|&i| entries[i].id.clone());
        let kept_id = entries[kept].id.clone();
        for &i in &predecessors {
            if close_entry(&mut entries[i], &kept_id, now_iso) {
                closed += 1;
            }
        }
        // Only add a back-link when the kept row has none; `link_successor`
        // also materializes `valid_from` from `created_at` when unset.
        if let Some(pred_id) = predecessor_id {
            if entries[kept].supersedes.is_none() {
                link_successor(&mut entries[kept], &pred_id);
            }
        }
    }
    closed
}

/// Clear dangling `superseded_by` / `supersedes` pointers, returning the count.
fn repair_chain_links(entries: &mut [MemoryEntry]) -> usize {
    let ids: HashSet<String> = entries.iter().map(|e| e.id.clone()).collect();
    let mut repaired = 0;
    for entry in entries.iter_mut() {
        if let Some(target) = entry.superseded_by.as_deref() {
            if !ids.contains(target) {
                warn!(
                    "memory.consolidation: clearing dangling superseded_by on entry {}",
                    entry.id
                );
                entry.superseded_by = None;
                repaired += 1;
            }
        }
        if let Some(target) = entry.supersedes.as_deref() {
            if !ids.contains(target) {
                warn!(
                    "memory.consolidation: clearing dangling supersedes on entry {}",
                    entry.id
                );
                entry.supersedes = None;
                repaired += 1;
            }
        }
    }
    repaired
}

/// Run one deterministic consolidation pass over `store`. All mutations are
/// persisted atomically by [`MemoryStore::apply_consolidation`]; report-only
/// clusters never trigger a write.
pub async fn consolidate_store(store: &MemoryStore) -> Result<ConsolidationDelta, MemoryError> {
    let now_iso = chrono::Utc::now().to_rfc3339();
    store
        .apply_consolidation(
            |entries| ConsolidationDelta {
                entries_closed: compact_topic_groups(entries, &now_iso),
                links_repaired: repair_chain_links(entries),
                clusters_found: 0,
            },
            // Report-only clustering runs on a snapshot after store locks drop.
            |entries| count_near_duplicate_clusters(entries, &now_iso),
        )
        .await
}

/// Run consolidation over every store in `stores` (registry-wide in the
/// daemon). Degraded or failing stores are skipped once with a warning and
/// never abort the pass. Logs one summary line per store with counts only —
/// no raw memory content.
pub async fn consolidate_stores(stores: &[Arc<MemoryStore>]) -> ConsolidationSummary {
    let mut summary = ConsolidationSummary::default();
    for store in stores {
        let path = store.file_path().await.display().to_string();
        if store.degraded_reason().await.is_some() {
            warn!("memory.consolidation: skipping degraded store {}", path);
            summary.stores_skipped += 1;
            continue;
        }
        match consolidate_store(store).await {
            Ok(delta) => {
                summary.stores_processed += 1;
                summary.entries_closed += delta.entries_closed;
                summary.links_repaired += delta.links_repaired;
                summary.clusters_found += delta.clusters_found;
                info!(
                    "memory.consolidation: store={} closed={} repaired={} clusters={}",
                    path, delta.entries_closed, delta.links_repaired, delta.clusters_found
                );
            }
            Err(e) => {
                warn!(
                    "memory.consolidation: skipping store {} after consolidation error: {}",
                    path, e
                );
                summary.stores_skipped += 1;
            }
        }
    }
    summary
}

#[cfg(test)]
#[path = "consolidation_tests.rs"]
mod tests;
