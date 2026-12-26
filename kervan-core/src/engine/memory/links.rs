//! 1-hop provenance / supersede link expansion for memory search scoring (#1366).
//!
//! A keyword hit lifts sibling entries from the same structured provenance
//! (`deliverable:<urn>`, `incident:<key>`, `evolution:<id>`) and its direct
//! `supersedes` / `superseded_by` neighbours. Expansion is one hop, in-memory
//! only, and never lets a linked neighbour displace a keyword hit.

use super::temporal;
use super::{MemoryCategory, MemoryEntry, MemoryStore};

/// Score bonus given to a non-hit entry admitted through 1-hop link expansion.
/// Deliberately small (0.1) so keyword coverage and importance keep direct
/// matches ahead of neighbours while still letting neighbours cross the
/// result limit.
pub const LINK_WEIGHT: f64 = 0.1;

/// Ranked search result plus ids of entries admitted only via link expansion.
#[derive(Debug, Clone, Default)]
pub struct ScoredSearch {
    pub entries: Vec<(f64, MemoryEntry)>,
    pub linked: Vec<String>,
}

/// Normalized provenance key from a structured `source` or `topic_key`.
fn normalize_provenance_key(value: &str) -> Option<String> {
    if let Some(rest) = value.strip_prefix("evolution:") {
        return (!rest.is_empty()).then(|| value.to_string());
    }
    temporal::derive_topic_key(value)
}

/// Provenance `(kind, key)` of an entry flattened into one comparable key.
///
/// Derived from the structured `source`, matching the bi-temporal `topic_key`
/// derived in #1361 (and on the `parse_entries` load path) for `deliverable:` /
/// `incident:` sources. `evolution:<id>` is a search-only provenance prefix.
/// An explicit `topic_key` can only confirm the same provenance, never
/// manufacture or override one: unstructured sources (`auto`, `user`) and
/// explicit non-provenance or conflicting topic keys have no link key.
pub fn provenance_link_key(entry: &MemoryEntry) -> Option<String> {
    let key = normalize_provenance_key(&entry.source)?;
    if let Some(topic) = entry.topic_key.as_deref() {
        if normalize_provenance_key(topic).as_deref() != Some(key.as_str()) {
            return None;
        }
    }
    Some(key)
}

fn is_direct_supersede_neighbor(a: &MemoryEntry, b: &MemoryEntry) -> bool {
    if a.id.is_empty() || b.id.is_empty() {
        return false;
    }
    a.supersedes.as_deref() == Some(b.id.as_str())
        || a.superseded_by.as_deref() == Some(b.id.as_str())
        || b.supersedes.as_deref() == Some(a.id.as_str())
        || b.superseded_by.as_deref() == Some(a.id.as_str())
}

/// Combine keyword `hits` (sorted by descending score) with 1-hop neighbours
/// drawn from `visible`, then rank once and truncate to `limit`.
///
/// Only top-`limit` hits seed expansion. Hits always outrank linked neighbours,
/// so expansion never displaces a keyword match. Neighbour candidates must be
/// temporally active even when the temporal read gate is disabled: a closed
/// version can appear only as a keyword hit, never as a `linked` neighbour.
pub fn expand(
    visible: &[&MemoryEntry],
    hits: Vec<(f64, MemoryEntry)>,
    now_iso: &str,
    limit: usize,
) -> ScoredSearch {
    if limit == 0 || hits.is_empty() {
        return ScoredSearch::default();
    }
    let seed_keys: std::collections::HashSet<String> = hits
        .iter()
        .take(limit)
        .filter_map(|(_, e)| provenance_link_key(e))
        .collect();
    let seeds: Vec<&MemoryEntry> = hits.iter().take(limit).map(|(_, e)| e).collect();
    let hit_ids: std::collections::HashSet<&str> =
        hits.iter().map(|(_, e)| e.id.as_str()).collect();

    let linked: Vec<(f64, MemoryEntry)> = visible
        .iter()
        .filter(|e| !hit_ids.contains(e.id.as_str()))
        .filter(|e| temporal::is_active(e, now_iso))
        .filter(|e| {
            provenance_link_key(e)
                .map(|k| seed_keys.contains(&k))
                .unwrap_or(false)
                || seeds.iter().any(|s| is_direct_supersede_neighbor(e, s))
        })
        .map(|e| (LINK_WEIGHT, (*e).clone()))
        .collect();

    let mut ranked: Vec<(bool, f64, MemoryEntry)> = hits
        .into_iter()
        .map(|(s, e)| (true, s, e))
        .chain(linked.into_iter().map(|(s, e)| (false, s, e)))
        .collect();
    // Keyword hits first, then score descending, then id for stable ties.
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
    ranked.truncate(limit);
    let linked_ids = ranked
        .iter()
        .filter(|(is_hit, _, _)| !*is_hit)
        .map(|(_, _, e)| e.id.clone())
        .collect();
    ScoredSearch {
        entries: ranked.into_iter().map(|(_, s, e)| (s, e)).collect(),
        linked: linked_ids,
    }
}

impl MemoryStore {
    /// Search with 1-hop link expansion, returning ranked entries plus the
    /// ids of neighbours admitted by expansion (#1366). Shares `search_scored`'s
    /// temporal and category filtering.
    pub async fn search_scored_with_links(
        &self,
        query: &str,
        category: Option<MemoryCategory>,
        incident_only: bool,
        limit: usize,
    ) -> ScoredSearch {
        let entries = self.list().await;
        super::search::score_entries_with_links(
            &entries,
            query,
            category,
            incident_only,
            limit,
            self.decay_config().temporal_enabled,
        )
    }
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;
