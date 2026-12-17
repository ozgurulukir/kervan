//! Fleet-wide hybrid semantic deliverable search engine.
//!
//! Combines Okapi BM25 lexical inverted indexing with dense vector similarity
//! via Reciprocal Rank Fusion (RRF), scoring deliverables across all registered
//! workspaces in the fleet.

pub mod bm25;
pub mod fleet_search;
pub mod hybrid;
pub mod indexer;
pub mod vector;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

pub use bm25::{tokenize, BM25Index};
pub use fleet_search::index_all_fleet_projects;
pub use hybrid::{reciprocal_rank_fusion, SearchResultItem};
pub use indexer::{build_document, extract_excerpt, SearchDocument};
pub use vector::{cosine_similarity, EmbeddingProvider, LocalHeuristicEmbedding, VectorIndex};

use crate::config::CatalogSearchConfig;
use crate::engine::catalog::entry::IndexEntry;
use crate::mesh::wire_scrubber::WireScrubber;

/// Thread-safe hybrid search engine for catalog deliverables.
#[derive(Clone)]
pub struct CatalogSearchEngine {
    bm25: Arc<RwLock<BM25Index>>,
    vector: Arc<RwLock<VectorIndex>>,
    docs: Arc<RwLock<HashMap<String, SearchDocument>>>,
    embedder: Arc<dyn EmbeddingProvider>,
    max_doc_bytes: usize,
    enabled: bool,
    /// Installed by the daemon from `config.wire_secret_values()` so emitted
    /// search fields cannot carry configured exact secrets (#1187). `Arc`
    /// keeps the engine `Clone` without requiring `WireScrubber: Clone`.
    scrubber: Arc<WireScrubber>,
}

impl CatalogSearchEngine {
    /// Create a new CatalogSearchEngine from typed configuration.
    pub fn new(config: &CatalogSearchConfig) -> Self {
        let embedder: Arc<dyn EmbeddingProvider> = Arc::new(LocalHeuristicEmbedding::new(128));
        Self::new_with_embedder(config, embedder)
    }

    /// Create a new CatalogSearchEngine with a custom embedding provider.
    pub fn new_with_embedder(
        config: &CatalogSearchConfig,
        embedder: Arc<dyn EmbeddingProvider>,
    ) -> Self {
        Self {
            bm25: Arc::new(RwLock::new(BM25Index::new())),
            vector: Arc::new(RwLock::new(VectorIndex::new())),
            docs: Arc::new(RwLock::new(HashMap::new())),
            embedder,
            max_doc_bytes: config.max_doc_bytes,
            enabled: config.enabled,
            scrubber: Arc::new(WireScrubber::default()),
        }
    }

    /// Install the daemon's configured scrubber before the engine is shared.
    pub fn with_scrubber(mut self, scrubber: WireScrubber) -> Self {
        self.scrubber = Arc::new(scrubber);
        self
    }

    /// Check if hybrid search is enabled by configuration.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Maximum document excerpt bytes to index per deliverable.
    pub fn max_doc_bytes(&self) -> usize {
        self.max_doc_bytes
    }

    /// Total number of indexed documents.
    pub async fn doc_count(&self) -> usize {
        self.docs.read().await.len()
    }

    /// Index or update a single deliverable entry.
    pub async fn index_entry(
        &self,
        project_slug: &str,
        workspace_root: &Path,
        entry: &IndexEntry,
        is_fresh: bool,
    ) {
        let doc = build_document(
            project_slug,
            workspace_root,
            entry,
            is_fresh,
            self.max_doc_bytes,
        );
        let search_text = doc.to_search_text();
        let doc_id = doc.urn.clone();

        // 1. BM25 Indexing
        {
            let mut bm25 = self.bm25.write().await;
            bm25.insert(&doc_id, &search_text);
        }

        // 2. Vector Indexing
        if let Ok(embedding) = self.embedder.embed(&search_text).await {
            let mut vector = self.vector.write().await;
            vector.insert(doc_id.clone(), embedding);
        }

        // 3. Document Metadata Store
        {
            let mut docs = self.docs.write().await;
            docs.insert(doc_id, doc);
        }
    }

    /// Remove a deliverable by its URN.
    pub async fn remove_entry(&self, urn: &str) -> bool {
        let mut bm25 = self.bm25.write().await;
        let mut vector = self.vector.write().await;
        let mut docs = self.docs.write().await;

        bm25.remove(urn);
        vector.remove(urn);
        docs.remove(urn).is_some()
    }

    /// Evict all documents belonging to a project (e.g. on cache clear).
    pub async fn remove_project(&self, project_slug: &str) -> usize {
        let urns_to_remove: Vec<String> = {
            let docs = self.docs.read().await;
            docs.values()
                .filter(|d| d.project_slug.eq_ignore_ascii_case(project_slug))
                .map(|d| d.urn.clone())
                .collect()
        };

        let count = urns_to_remove.len();
        let mut bm25 = self.bm25.write().await;
        let mut vector = self.vector.write().await;
        let mut docs = self.docs.write().await;

        for urn in urns_to_remove {
            bm25.remove(&urn);
            vector.remove(&urn);
            docs.remove(&urn);
        }

        count
    }

    /// Update freshness state for an indexed document.
    pub async fn update_freshness(&self, urn: &str, is_fresh: bool) -> bool {
        let mut docs = self.docs.write().await;
        if let Some(doc) = docs.get_mut(urn) {
            doc.is_fresh = is_fresh;
            true
        } else {
            false
        }
    }

    /// Execute a hybrid semantic search query.
    pub async fn search(
        &self,
        query: &str,
        project_filter: Option<&str>,
        limit: usize,
    ) -> Vec<SearchResultItem> {
        let q = query.trim();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }

        // Candidate depth for each leg. `limit` is caller-supplied and this is
        // the only arithmetic applied to it, so the multiply saturates: with
        // `overflow-checks = true` + `panic = "abort"` an unchecked `limit * 3`
        // on `usize::MAX` aborts the whole daemon (issue #633). Clamping lives
        // at the tool boundary (`CATALOG_MAX_LIMIT`); this keeps the engine
        // infallible for every other caller.
        let fetch_k = limit.saturating_mul(3).max(50);

        // 1. BM25 scoring
        let bm25_ranks = {
            let bm25 = self.bm25.read().await;
            bm25.search(q, fetch_k)
        };

        // 2. Vector scoring
        let vec_ranks = match self.embedder.embed(q).await {
            Ok(q_vec) => {
                let vec_index = self.vector.read().await;
                vec_index.search(&q_vec, fetch_k)
            }
            Err(_) => Vec::new(),
        };

        // 3. RRF merge
        let all_results = {
            let docs = self.docs.read().await;
            reciprocal_rank_fusion(
                &bm25_ranks,
                &vec_ranks,
                &docs,
                fetch_k,
                self.scrubber.as_ref(),
            )
        };

        // 4. Project filter & limit
        let mut filtered: Vec<SearchResultItem> = if let Some(proj) = project_filter {
            all_results
                .into_iter()
                .filter(|item| item.project.eq_ignore_ascii_case(proj))
                .collect()
        } else {
            all_results
        };

        if filtered.len() > limit {
            filtered.truncate(limit);
        }

        filtered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression (issue #633): `limit` reached `fetch_k = limit * 3` unchecked,
    /// so `usize::MAX` panicked ("attempt to multiply with overflow") and —
    /// with `overflow-checks = true` + `panic = "abort"` — killed the daemon.
    /// The engine is public and takes any `usize`, so the arithmetic itself
    /// must be infallible regardless of what the tool layer clamps.
    #[tokio::test]
    async fn test_search_saturates_usize_max_limit() {
        let engine = CatalogSearchEngine::new(&CatalogSearchConfig::default());

        let results = engine.search("anything", None, usize::MAX).await;
        assert!(
            results.len() <= engine.doc_count().await,
            "results must stay bounded by the index size"
        );

        // Same for the other project-filtered entry point and for an absurd
        // but non-maximal value (proves saturation, not just a lucky branch).
        let filtered = engine.search("anything", Some("proj"), usize::MAX).await;
        assert!(filtered.is_empty());
        let _ = engine.search("anything", None, usize::MAX / 2).await;
    }

    /// The saturation must not change ordinary limits: a zero limit and a blank
    /// query still short-circuit to an empty result set, before `fetch_k`.
    #[tokio::test]
    async fn test_search_keeps_ordinary_limits_unchanged() {
        let engine = CatalogSearchEngine::new(&CatalogSearchConfig::default());
        assert!(engine.search("anything", None, 0).await.is_empty());
        assert!(engine.search("   ", None, usize::MAX).await.is_empty());
    }
}
