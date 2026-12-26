//! Scored keyword search helper over memory entries.
//!
//! Provides query term extraction, importance-weighted scoring,
//! and category/incident filtering.

use super::links::{self, ScoredSearch};
use super::temporal;
use super::{MemoryCategory, MemoryEntry};

pub use super::links::{provenance_link_key, LINK_WEIGHT};

/// Weight of entry importance relative to the query-match ratio when scoring.
pub const IMPORTANCE_WEIGHT: f64 = 0.25;

/// Lowercased, deduplicated query terms of length >= 2.
pub fn query_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = query
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .filter(|w| w.chars().count() >= 2)
        .collect();
    terms.sort();
    terms.dedup();
    if terms.is_empty() {
        let q = query.trim().to_lowercase();
        if !q.is_empty() {
            terms.push(q);
        }
    }
    terms
}

/// Score of an entry for the query, or None when nothing matches.
///
/// Match coverage dominates; importance breaks near-ties so a 1.0-importance
/// memory outranks a 0.2 one at equal coverage.
pub fn entry_score(content_lower: &str, terms: &[String], importance: f64) -> Option<f64> {
    let matched = terms
        .iter()
        .filter(|t| content_lower.contains(t.as_str()))
        .count();
    if matched == 0 {
        return None;
    }
    Some(matched as f64 / terms.len() as f64 + IMPORTANCE_WEIGHT * importance)
}

/// Score and rank memory entries matching query and optional category filter.
///
/// Archive filtering only — the pre-bi-temporal behavior. Prefer
/// [`score_entries_with_temporal`] from store-backed callers so the
/// `memory.temporal_enabled` gate applies (#1361).
pub fn score_entries(
    entries: &[MemoryEntry],
    query: &str,
    category: Option<MemoryCategory>,
    incident_only: bool,
    limit: usize,
) -> Vec<(f64, MemoryEntry)> {
    score_entries_with_temporal(entries, query, category, incident_only, limit, false)
}

/// [`score_entries`] with bi-temporal filtering and 1-hop link expansion
/// (#1366): when `temporal_enabled`, entries whose validity window has closed
/// are excluded alongside archived ones. Disabled, temporal validity is not
/// enforced on keyword hits, but link expansion still lifts only active
/// neighbours so closed versions never re-enter via a link.
pub fn score_entries_with_temporal(
    entries: &[MemoryEntry],
    query: &str,
    category: Option<MemoryCategory>,
    incident_only: bool,
    limit: usize,
    temporal_enabled: bool,
) -> Vec<(f64, MemoryEntry)> {
    score_entries_with_links(
        entries,
        query,
        category,
        incident_only,
        limit,
        temporal_enabled,
    )
    .entries
}

/// [`score_entries_with_temporal`] plus the ids of entries admitted only
/// through 1-hop provenance / supersede link expansion (#1366).
pub fn score_entries_with_links(
    entries: &[MemoryEntry],
    query: &str,
    category: Option<MemoryCategory>,
    incident_only: bool,
    limit: usize,
    temporal_enabled: bool,
) -> ScoredSearch {
    let terms = query_terms(query);
    if terms.is_empty() || limit == 0 {
        return ScoredSearch::default();
    }
    let now_iso = chrono::Utc::now().to_rfc3339();

    let visible: Vec<&MemoryEntry> = entries
        .iter()
        .filter(|e| temporal::is_visible(e, &now_iso, temporal_enabled))
        .filter(|e| {
            if incident_only {
                e.source.starts_with("incident:")
            } else if let Some(ref cat) = category {
                &e.category == cat
            } else {
                true
            }
        })
        .collect();

    let mut hits: Vec<(f64, MemoryEntry)> = visible
        .iter()
        .filter_map(|e| {
            entry_score(&e.content.to_lowercase(), &terms, e.importance).map(|s| (s, (*e).clone()))
        })
        .collect();
    hits.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.id.cmp(&b.1.id))
    });

    links::expand(&visible, hits, &now_iso, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_query_terms_parsing() {
        assert_eq!(
            query_terms("The DB config of the db"),
            vec![
                "config".to_string(),
                "db".to_string(),
                "of".to_string(),
                "the".to_string()
            ]
        );
        assert_eq!(query_terms("a & b"), vec!["a & b".to_string()]);
        assert_eq!(query_terms("x"), vec!["x".to_string()]);
        assert_eq!(query_terms("   "), Vec::<String>::new());
    }

    #[test]
    fn test_entry_score_matching() {
        let terms = query_terms("postgres port");
        assert!(entry_score("redis runs on 6379", &terms, 1.0).is_none());
        let s = entry_score("postgres runs on port 5433", &terms, 0.5).unwrap();
        assert!((s - 1.125).abs() < 1e-9);
    }
}
