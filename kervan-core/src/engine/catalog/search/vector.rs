//! Dense vector indexing and similarity ranking for catalog deliverables.
//!
//! Provides a modular `EmbeddingProvider` interface, an offline deterministic
//! heuristic embedding provider, and cosine similarity ranking.

use std::collections::HashMap;

/// Trait for generating dense vector embeddings from text chunks.
#[async_trait::async_trait]
pub trait EmbeddingProvider: Send + Sync {
    /// Generate a normalized embedding vector for the given text.
    async fn embed(&self, text: &str) -> Result<Vec<f32>, String>;
}

/// Compute cosine similarity between two float vectors in range [-1.0, 1.0].
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }

    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;

    for (x, y) in a.iter().zip(b.iter()) {
        dot += (*x as f64) * (*y as f64);
        norm_a += (*x as f64).powi(2);
        norm_b += (*y as f64).powi(2);
    }

    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom > 1e-9 {
        (dot / denom).clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Fast, deterministic, zero-network embedding provider using locality-sensitive
/// Fast, deterministic, zero-network embedding provider using locality-sensitive
/// feature hashing over words and character n-grams.
#[derive(Debug, Clone)]
pub struct LocalHeuristicEmbedding {
    dim: usize,
}

impl Default for LocalHeuristicEmbedding {
    fn default() -> Self {
        Self::new(128)
    }
}

impl LocalHeuristicEmbedding {
    /// Create a local embedding generator with the specified dimension (e.g. 128 or 256).
    pub fn new(dim: usize) -> Self {
        Self { dim: dim.max(32) }
    }

    fn hash_feature(&self, feature: &str) -> (usize, f32) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut hasher = DefaultHasher::new();
        feature.hash(&mut hasher);
        let h = hasher.finish();

        let index = (h as usize) % self.dim;
        let sign = if (h >> 32) & 1 == 1 { 1.0f32 } else { -1.0f32 };
        (index, sign)
    }
}

#[async_trait::async_trait]
impl EmbeddingProvider for LocalHeuristicEmbedding {
    async fn embed(&self, text: &str) -> Result<Vec<f32>, String> {
        let mut vec = vec![0.0f32; self.dim];
        let tokens = super::bm25::tokenize(text);

        for token in &tokens {
            let clean = token.to_ascii_lowercase();
            if clean.is_empty() {
                continue;
            }

            // 1. Full word feature
            let (idx, sign) = self.hash_feature(&clean);
            vec[idx] += sign * 2.0;

            // 2. Morphological stem features
            if clean.len() > 3 && clean.ends_with('s') {
                let stem = &clean[..clean.len() - 1];
                let (s_idx, s_sign) = self.hash_feature(stem);
                vec[s_idx] += s_sign * 1.5;
            }
            if clean.len() > 5 && clean.ends_with("tion") {
                let stem = &clean[..clean.len() - 4];
                let (s_idx, s_sign) = self.hash_feature(stem);
                vec[s_idx] += s_sign * 1.5;
            }
            if clean.len() > 5 && clean.ends_with("ing") {
                let stem = &clean[..clean.len() - 3];
                let (s_idx, s_sign) = self.hash_feature(stem);
                vec[s_idx] += s_sign * 1.5;
            }

            // 3. Character 3-grams and 4-grams for subword similarity
            let chars: Vec<char> = clean.chars().collect();
            if chars.len() >= 3 {
                for window in chars.windows(3) {
                    let gram: String = window.iter().collect();
                    let (g_idx, g_sign) = self.hash_feature(&gram);
                    vec[g_idx] += g_sign * 0.8;
                }
            }
            if chars.len() >= 4 {
                for window in chars.windows(4) {
                    let gram: String = window.iter().collect();
                    let (g_idx, g_sign) = self.hash_feature(&gram);
                    vec[g_idx] += g_sign * 0.5;
                }
            }
        }

        // L2 normalization
        let norm: f32 = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 1e-6 {
            for v in vec.iter_mut() {
                *v /= norm;
            }
        }

        Ok(vec)
    }
}

/// In-memory dense vector index.
#[derive(Debug, Clone, Default)]
pub struct VectorIndex {
    vectors: HashMap<String, Vec<f32>>,
}

impl VectorIndex {
    pub fn new() -> Self {
        Self {
            vectors: HashMap::new(),
        }
    }

    pub fn doc_count(&self) -> usize {
        self.vectors.len()
    }

    pub fn insert(&mut self, doc_id: String, embedding: Vec<f32>) {
        self.vectors.insert(doc_id, embedding);
    }

    pub fn remove(&mut self, doc_id: &str) -> bool {
        self.vectors.remove(doc_id).is_some()
    }

    pub fn contains(&self, doc_id: &str) -> bool {
        self.vectors.contains_key(doc_id)
    }

    /// Search for documents nearest to the query vector by cosine similarity.
    pub fn search(&self, query_vec: &[f32], top_k: usize) -> Vec<(String, f64)> {
        if self.vectors.is_empty() || top_k == 0 {
            return Vec::new();
        }

        let mut scored: Vec<(String, f64)> = self
            .vectors
            .iter()
            .map(|(doc_id, emb)| {
                let sim = cosine_similarity(query_vec, emb);
                (doc_id.clone(), sim)
            })
            .filter(|(_, sim)| *sim > 0.0)
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        if scored.len() > top_k {
            scored.truncate(top_k);
        }

        scored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_local_heuristic_embedding_similarity() {
        let provider = LocalHeuristicEmbedding::new(64);

        let v_auth = provider
            .embed("Verifies bearer tokens and validates JWT signatures")
            .await
            .unwrap();
        let v_query = provider.embed("token validation").await.unwrap();
        let v_unrelated = provider
            .embed("Database migration for user table schema")
            .await
            .unwrap();

        let sim_relevant = cosine_similarity(&v_auth, &v_query);
        let sim_unrelated = cosine_similarity(&v_unrelated, &v_query);

        assert!(
            sim_relevant > sim_unrelated,
            "relevant query ({}) should score higher than unrelated ({})",
            sim_relevant,
            sim_unrelated
        );
    }

    #[tokio::test]
    async fn test_vector_index_search() {
        let provider = LocalHeuristicEmbedding::new(64);
        let mut index = VectorIndex::new();

        let v1 = provider.embed("auth token validation").await.unwrap();
        let v2 = provider.embed("billing invoice generator").await.unwrap();

        index.insert("auth".to_string(), v1);
        index.insert("billing".to_string(), v2);

        let q = provider.embed("tokens").await.unwrap();
        let results = index.search(&q, 5);

        assert!(!results.is_empty());
        assert_eq!(results[0].0, "auth");
    }
}
