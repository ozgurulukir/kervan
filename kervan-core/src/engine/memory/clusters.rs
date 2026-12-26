//! Near-duplicate clustering over active memory entries (#1365, #1369).
//!
//! Shared by the deterministic pass (report-only counting) and the idle-time
//! proposal stage (actual candidate entry ids). Same-category actives are
//! grouped by `query_terms` Jaccard similarity >=
//! [`NEAR_DUPLICATE_JACCARD_THRESHOLD`] using union-find; never mutates entries.

use std::collections::{BTreeMap, BTreeSet};

use super::search::query_terms;
use super::store::MemoryEntry;
use super::temporal::is_active;

/// Exact rational form of [`NEAR_DUPLICATE_JACCARD_THRESHOLD`] for pair pruning.
const JACCARD_NUM: usize = 9;
const JACCARD_DEN: usize = 10;

/// Minimum Jaccard similarity over `query_terms` for two same-category actives
/// to be counted in a near-duplicate cluster. Report-only in v1.
pub const NEAR_DUPLICATE_JACCARD_THRESHOLD: f64 = JACCARD_NUM as f64 / JACCARD_DEN as f64;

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

/// Connected components of size >= 2 over same-category actives whose
/// `query_terms` Jaccard >= threshold. Returns the entry indices of each
/// cluster in deterministic order; never mutates entries.
pub fn near_duplicate_clusters(entries: &[MemoryEntry], now_iso: &str) -> Vec<Vec<usize>> {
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

    let mut clusters = Vec::new();
    for group in by_category.values() {
        let n = group.len();
        let mut parent: Vec<usize> = (0..n).collect();
        for i in 0..n {
            for j in (i + 1)..n {
                // Jaccard <= min/max; `den * min < num * max` rules out the pair.
                let len_i = group[i].1.len();
                let len_j = group[j].1.len();
                if JACCARD_DEN * len_i.min(len_j) < JACCARD_NUM * len_i.max(len_j) {
                    continue;
                }
                if jaccard(&group[i].1, &group[j].1) >= NEAR_DUPLICATE_JACCARD_THRESHOLD {
                    let ri = union_find_find(&mut parent, i);
                    let rj = union_find_find(&mut parent, j);
                    if ri != rj {
                        parent[ri] = rj;
                    }
                }
            }
        }
        let mut components: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (k, (idx, _)) in group.iter().enumerate() {
            let root = union_find_find(&mut parent, k);
            components.entry(root).or_default().push(*idx);
        }
        clusters.extend(components.into_values().filter(|c| c.len() >= 2));
    }
    clusters
}

/// Count near-duplicate clusters of size >= 2 (the #1365 report-only delta).
pub fn count_near_duplicate_clusters(entries: &[MemoryEntry], now_iso: &str) -> usize {
    near_duplicate_clusters(entries, now_iso).len()
}
