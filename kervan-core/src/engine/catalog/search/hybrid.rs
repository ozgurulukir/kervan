//! Hybrid search ranking via Reciprocal Rank Fusion (RRF).
//!
//! Merges lexical (BM25) and dense vector rank lists:
//! `Score = 1/(60 + r_bm25) + 1/(60 + r_vec)`
//! with freshness factor boost for up-to-date deliverables.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::indexer::SearchDocument;
use crate::mesh::wire_scrubber::WireScrubber;

/// Ranked search result item with metadata and freshness badge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResultItem {
    pub project: String,
    pub urn: String,
    pub category: String,
    pub path: String,
    pub name: String,
    pub description: Option<String>,
    pub score: f64,
    pub freshness_badge: String,
    pub is_fresh: bool,
    pub excerpt_snippet: Option<String>,
}

/// Merge BM25 and Vector search results using Reciprocal Rank Fusion (RRF).
///
/// Constant $k = 60$ ensures stable score distribution. Fresh deliverables
/// receive a 15% freshness factor boost to outrank stale ones.
///
/// `scrubber` is the daemon's configured scrubber (exact secrets included);
/// callers construct it once, not per result. `urn`, `project` and `category`
/// are structural identifiers used for routing and filtering, so they are
/// deliberately left intact — scrubbing them would break result identity.
pub fn reciprocal_rank_fusion(
    bm25_results: &[(String, f64)],
    vec_results: &[(String, f64)],
    docs: &HashMap<String, SearchDocument>,
    top_k: usize,
    scrubber: &WireScrubber,
) -> Vec<SearchResultItem> {
    const K: f64 = 60.0;
    const FRESHNESS_BOOST: f64 = 1.15;

    let mut scores: HashMap<String, f64> = HashMap::new();

    // 1. Accumulate BM25 reciprocal ranks (1-based)
    for (rank_0, (doc_id, _)) in bm25_results.iter().enumerate() {
        let r = (rank_0 + 1) as f64;
        let rrf = 1.0 / (K + r);
        *scores.entry(doc_id.clone()).or_insert(0.0) += rrf;
    }

    // 2. Accumulate Vector reciprocal ranks (1-based)
    for (rank_0, (doc_id, _)) in vec_results.iter().enumerate() {
        let r = (rank_0 + 1) as f64;
        let rrf = 1.0 / (K + r);
        *scores.entry(doc_id.clone()).or_insert(0.0) += rrf;
    }

    // 3. Map to SearchResultItem and apply freshness boost
    let mut items: Vec<SearchResultItem> = scores
        .into_iter()
        .filter_map(|(doc_id, mut score)| {
            let doc = docs.get(&doc_id)?;

            if doc.is_fresh {
                score *= FRESHNESS_BOOST;
            }

            let freshness_badge = if doc.is_fresh {
                "🟢 Fresh".to_string()
            } else {
                "🔴 Stale".to_string()
            };

            let snippet = doc.excerpt.as_ref().map(|exc| {
                let scrubbed = scrubber.scrub_text(exc);
                let exc = scrubbed.as_str();
                if exc.len() > 160 {
                    let truncated =
                        crate::tools::builtins::unified_search_types::truncate_to_char_boundary(
                            exc, 157,
                        );
                    format!("{}...", truncated)
                } else {
                    exc.to_string()
                }
            });

            Some(SearchResultItem {
                project: doc.project_slug.clone(),
                urn: doc.urn.clone(),
                category: doc.category.clone(),
                // These three become tool-result title/snippet text (#1187).
                path: scrubber.scrub_text(&doc.path),
                name: scrubber.scrub_text(&doc.name),
                description: doc.description.as_ref().map(|d| scrubber.scrub_text(d)),
                score,
                freshness_badge,
                is_fresh: doc.is_fresh,
                excerpt_snippet: snippet,
            })
        })
        .collect();

    // Sort by descending score
    items.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if items.len() > top_k {
        items.truncate(top_k);
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn make_test_doc(urn: &str, is_fresh: bool) -> SearchDocument {
        SearchDocument {
            doc_id: urn.to_string(),
            project_slug: "test-proj".to_string(),
            urn: urn.to_string(),
            category: "artifact".to_string(),
            name: "item".to_string(),
            path: "item.txt".to_string(),
            description: Some("test description".to_string()),
            excerpt: Some("test excerpt".to_string()),
            updated_at: Utc::now(),
            is_fresh,
        }
    }

    #[test]
    fn test_reciprocal_rank_fusion_combined_ranking() {
        let mut docs = HashMap::new();
        docs.insert("doc1".to_string(), make_test_doc("doc1", true));
        docs.insert("doc2".to_string(), make_test_doc("doc2", false));
        docs.insert("doc3".to_string(), make_test_doc("doc3", true));

        // doc1 is rank 1 in BM25 and rank 1 in Vector
        let bm25 = vec![("doc1".to_string(), 10.0), ("doc2".to_string(), 5.0)];
        let vec = vec![("doc1".to_string(), 0.9), ("doc3".to_string(), 0.8)];

        let results = reciprocal_rank_fusion(&bm25, &vec, &docs, 10, &WireScrubber::default());
        assert!(!results.is_empty());
        assert_eq!(results[0].urn, "doc1", "doc1 in both lists must rank first");
        assert!(results[0].is_fresh);
        assert_eq!(results[0].freshness_badge, "🟢 Fresh");
    }

    #[test]
    fn test_freshness_boost_prioritizes_fresh_over_stale() {
        let mut docs = HashMap::new();
        // doc_fresh is fresh, doc_stale is stale
        docs.insert("doc_fresh".to_string(), make_test_doc("doc_fresh", true));
        docs.insert("doc_stale".to_string(), make_test_doc("doc_stale", false));

        // Both have identical ranks (e.g. rank 1 in separate single lists)
        let bm25 = vec![("doc_stale".to_string(), 10.0)];
        let vec = vec![("doc_fresh".to_string(), 0.9)];

        let results = reciprocal_rank_fusion(&bm25, &vec, &docs, 10, &WireScrubber::default());
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0].urn, "doc_fresh",
            "fresh item should outrank stale item on tie"
        );
        assert_eq!(results[1].freshness_badge, "🔴 Stale");
    }
}
