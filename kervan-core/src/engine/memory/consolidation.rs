//! Deterministic periodic consolidation pass for memory topics, chains and
//! near-duplicates (#1365).
//!
//! The pass runs on its own cadence inside the existing cleanup loop
//! (`cleanup.rs`), gated by `DecayConfig::consolidation_interval_hours` (`0` =
//! disabled). It makes no model calls and never changes entry content:
//!
//! 1. Duplicate-topic compaction: multiple active entries under one
//!    `(topic_key, category)` with identical content → keep the newest active,
//!    close the rest with `valid_until` + `superseded_by`.
//! 2. Multi-active repair: multiple actives under one topic with different
//!    content → keep the latest `valid_from`, close the rest with chain links.
//! 3. Chain integrity: clear `superseded_by` / `supersedes` pointing at a
//!    missing id (log the repair, no content changes).
//! 4. Near-duplicate detection (report-only): cluster same-category actives
//!    by `query_terms` Jaccard similarity >= [`NEAR_DUPLICATE_JACCARD_THRESHOLD`].
//!    v1 only counts and logs clusters; similarity alone never closes entries.
//!
//! All mutations go through [`MemoryStore::apply_consolidation`], which owns
//! the persist lock, degraded-store refusal and snapshot rollback. No file
//! writes happen in this module.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use tracing::{info, warn};

use super::search::query_terms;
use super::store::{MemoryEntry, MemoryError, MemoryStore};
use super::temporal::{
    close_entry, derive_topic_key, effective_valid_from, is_active, link_successor,
};

/// Minimum Jaccard similarity over `query_terms` for two same-category actives
/// to be counted in a near-duplicate cluster. Report-only in v1.
pub const NEAR_DUPLICATE_JACCARD_THRESHOLD: f64 = 0.9;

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

/// Deterministic recency key: `valid_from` (or `created_at`), then line order.
fn recency_key(entry: &MemoryEntry) -> (&str, &str) {
    (effective_valid_from(entry), entry.created_at.as_str())
}

/// Compact duplicate-content and multi-active groups under one
/// `(topic_key, category)`. Both cases keep the newest active by `valid_from`
/// and close the rest with `superseded_by` chain links. Returns the number of
/// entries closed.
fn compact_topic_groups(entries: &mut [MemoryEntry], now_iso: &str) -> usize {
    let mut groups: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        if entry.archived || !is_active(entry, now_iso) {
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
            .max_by(|&&a, &&b| {
                recency_key(&entries[a])
                    .cmp(&recency_key(&entries[b]))
                    .then_with(|| a.cmp(&b))
            })
            .expect("group has at least two indices");
        let mut predecessors: Vec<usize> = indices.iter().copied().filter(|&i| i != kept).collect();
        predecessors.sort_by(|&a, &b| {
            recency_key(&entries[a])
                .cmp(&recency_key(&entries[b]))
                .then_with(|| a.cmp(&b))
        });
        let predecessor_id = predecessors.last().map(|&i| entries[i].id.clone());
        let kept_id = entries[kept].id.clone();
        for &i in &predecessors {
            if close_entry(&mut entries[i], &kept_id, now_iso) {
                closed += 1;
            }
        }
        // Only add a back-link when the kept row has none, so an existing
        // chain is never rewritten. `link_successor` also materializes
        // `valid_from` from `created_at` when unset.
        if let Some(pred_id) = predecessor_id {
            if entries[kept].supersedes.is_none() {
                link_successor(&mut entries[kept], &pred_id);
            }
        }
    }
    closed
}

/// Clear dangling `superseded_by` / `supersedes` pointers. Returns the number
/// of pointers repaired; no content or validity fields are touched.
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

/// Jaccard similarity of two term sets; empty sets have similarity 0.
fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count();
    let union = a.union(b).count();
    intersection as f64 / union as f64
}

fn union_find_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Count connected components of size >= 2 over same-category active entries
/// whose `query_terms` Jaccard similarity is at least the threshold.
/// Report-only: never mutates the entries.
fn count_near_duplicate_clusters(entries: &[MemoryEntry], now_iso: &str) -> usize {
    let mut by_category: BTreeMap<String, Vec<(usize, BTreeSet<String>)>> = BTreeMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        if entry.archived || !is_active(entry, now_iso) {
            continue;
        }
        let terms: BTreeSet<String> = query_terms(&entry.content).into_iter().collect();
        if !terms.is_empty() {
            by_category
                .entry(entry.category.to_string())
                .or_default()
                .push((idx, terms));
        }
    }

    let mut clusters = 0;
    for group in by_category.values() {
        let n = group.len();
        let mut parent: Vec<usize> = (0..n).collect();
        for i in 0..n {
            for j in (i + 1)..n {
                if jaccard(&group[i].1, &group[j].1) >= NEAR_DUPLICATE_JACCARD_THRESHOLD {
                    let ri = union_find_find(&mut parent, i);
                    let rj = union_find_find(&mut parent, j);
                    if ri != rj {
                        parent[ri] = rj;
                    }
                }
            }
        }
        let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
        for k in 0..n {
            let root = union_find_find(&mut parent, k);
            *sizes.entry(root).or_default() += 1;
        }
        clusters += sizes.values().filter(|&&size| size >= 2).count();
    }
    clusters
}

/// Run one deterministic consolidation pass over `store`. All mutations are
/// persisted atomically by [`MemoryStore::apply_consolidation`]; report-only
/// clusters never trigger a write.
pub async fn consolidate_store(store: &MemoryStore) -> Result<ConsolidationDelta, MemoryError> {
    let now_iso = chrono::Utc::now().to_rfc3339();
    store
        .apply_consolidation(|entries| ConsolidationDelta {
            entries_closed: compact_topic_groups(entries, &now_iso),
            links_repaired: repair_chain_links(entries),
            clusters_found: count_near_duplicate_clusters(entries, &now_iso),
        })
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
