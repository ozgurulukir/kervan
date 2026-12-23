//! BM25 lexical token matching and inverted indexing for catalog deliverables.
//!
//! Provides identifier-aware tokenization (camelCase, snake_case, kebab-case)
//! and Okapi BM25 ranking for exact term matching.

use std::collections::{HashMap, HashSet};

fn push_unique_str(out: &mut Vec<String>, seen: &mut HashSet<String>, term: &str) {
    if !term.is_empty() && !seen.contains(term) {
        let owned = term.to_string();
        seen.insert(owned.clone());
        out.push(owned);
    }
}

fn push_unique_owned(out: &mut Vec<String>, seen: &mut HashSet<String>, term: String) {
    if !term.is_empty() && !seen.contains(&term) {
        seen.insert(term.clone());
        out.push(term);
    }
}

/// Extract searchable tokens from code identifiers, URNs, and descriptions.
///
/// Splits on:
/// - CamelCase / PascalCase transitions (e.g. `jwtVerifier` -> `jwt`, `verifier`)
/// - snake_case (e.g. `auth_service` -> `auth_service`, `auth`, `service`)
/// - kebab-case (e.g. `shared-sdk` -> `shared-sdk`, `shared`, `sdk`)
/// - Punctuation, path separators, and whitespace
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut seen = HashSet::new();

    // 1. Coarse split on whitespace and delimiter punctuation
    for raw_chunk in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ':' | '/'
                    | '\\'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | '"'
                    | '\''
                    | ','
                    | ';'
                    | '?'
                    | '!'
                    | '*'
                    | '+'
                    | '='
                    | '|'
                    | '#'
                    | '@'
                    | '%'
                    | '^'
                    | '&'
                    | '~'
                    | '`'
            )
    }) {
        let chunk = raw_chunk.trim();
        if chunk.is_empty() {
            continue;
        }

        // Keep coarse token in lowercase if not purely punctuation
        push_unique_owned(&mut tokens, &mut seen, chunk.to_ascii_lowercase());

        // 2. Sub-split on snake_case, kebab-case, or dot
        if chunk.contains('_') || chunk.contains('-') || chunk.contains('.') {
            for sub in chunk.split(['_', '-', '.']) {
                push_unique_owned(&mut tokens, &mut seen, sub.trim().to_ascii_lowercase());
            }
        }

        // 3. Sub-split on CamelCase transitions
        for part in split_camel_case(chunk) {
            push_unique_owned(&mut tokens, &mut seen, part.to_ascii_lowercase());
        }
    }

    // 4. Morphological suffix normalization (plurals, participles, nominalizations)
    let mut stems = Vec::new();
    for t in &tokens {
        if t.len() > 3 && t.ends_with('s') && !t.ends_with("ss") {
            push_unique_str(&mut stems, &mut seen, &t[..t.len() - 1]);
        }
        if t.len() > 5 && t.ends_with("tion") {
            let prefix = &t[..t.len() - 4];
            push_unique_owned(&mut stems, &mut seen, format!("{prefix}te"));
            push_unique_str(&mut stems, &mut seen, prefix);
        }
        if t.len() > 5 && t.ends_with("ing") {
            push_unique_str(&mut stems, &mut seen, &t[..t.len() - 3]);
        }
        if t.len() > 4 && t.ends_with("ed") {
            push_unique_str(&mut stems, &mut seen, &t[..t.len() - 2]);
        }
    }
    tokens.extend(stems);

    tokens
}

/// Helper to split CamelCase and PascalCase into constituent parts.
fn split_camel_case(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return parts;
    }

    let mut current = String::new();
    for i in 0..chars.len() {
        let c = chars[i];
        if c.is_alphabetic() {
            if i > 0 && c.is_uppercase() {
                let prev = chars[i - 1];
                let next_is_lower = i + 1 < chars.len() && chars[i + 1].is_lowercase();
                if (prev.is_lowercase() || next_is_lower) && !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            current.push(c);
        } else if !current.is_empty() {
            parts.push(std::mem::take(&mut current));
        }
    }

    if !current.is_empty() {
        parts.push(current);
    }

    parts
}

/// Okapi BM25 inverted index for fast keyword matching.
#[derive(Debug, Clone)]
pub struct BM25Index {
    k1: f64,
    b: f64,
    doc_count: usize,
    total_doc_len: usize,
    doc_lengths: HashMap<String, usize>,
    inverted_index: HashMap<String, HashMap<String, usize>>,
}

impl Default for BM25Index {
    fn default() -> Self {
        Self::new()
    }
}

impl BM25Index {
    /// Create a new BM25 index with default parameters ($k_1 = 1.2, b = 0.75$).
    pub fn new() -> Self {
        Self {
            k1: 1.2,
            b: 0.75,
            doc_count: 0,
            total_doc_len: 0,
            doc_lengths: HashMap::new(),
            inverted_index: HashMap::new(),
        }
    }

    /// Number of indexed documents.
    pub fn doc_count(&self) -> usize {
        self.doc_count
    }

    /// Insert or update a document in the index.
    pub fn insert(&mut self, doc_id: &str, text: &str) {
        if self.doc_lengths.contains_key(doc_id) {
            self.remove(doc_id);
        }

        let tokens = tokenize(text);
        let doc_len = tokens.len();
        if doc_len == 0 {
            return;
        }

        let mut term_freqs: HashMap<String, usize> = HashMap::new();
        for t in tokens {
            *term_freqs.entry(t).or_insert(0) += 1;
        }

        for (term, freq) in term_freqs {
            self.inverted_index
                .entry(term)
                .or_default()
                .insert(doc_id.to_string(), freq);
        }

        self.doc_lengths.insert(doc_id.to_string(), doc_len);
        self.doc_count += 1;
        self.total_doc_len += doc_len;
    }

    /// Remove a document by its ID.
    pub fn remove(&mut self, doc_id: &str) -> bool {
        if let Some(doc_len) = self.doc_lengths.remove(doc_id) {
            self.doc_count = self.doc_count.saturating_sub(1);
            self.total_doc_len = self.total_doc_len.saturating_sub(doc_len);

            self.inverted_index.retain(|_, postings| {
                postings.remove(doc_id);
                !postings.is_empty()
            });
            true
        } else {
            false
        }
    }

    /// Check if a document ID is in the index.
    pub fn contains(&self, doc_id: &str) -> bool {
        self.doc_lengths.contains_key(doc_id)
    }

    /// Query the index and return ranked (doc_id, score) pairs.
    pub fn search(&self, query: &str, top_k: usize) -> Vec<(String, f64)> {
        if self.doc_count == 0 || top_k == 0 {
            return Vec::new();
        }

        let query_tokens = tokenize(query);
        if query_tokens.is_empty() {
            return Vec::new();
        }

        let avgdl = self.total_doc_len as f64 / self.doc_count as f64;
        let mut scores: HashMap<String, f64> = HashMap::new();

        for term in query_tokens {
            if let Some(postings) = self.inverted_index.get(&term) {
                let n = postings.len() as f64;
                // Standard non-negative Okapi IDF
                let idf = ((self.doc_count as f64 - n + 0.5) / (n + 0.5) + 1.0).ln();

                for (doc_id, &tf) in postings {
                    let doc_len = self.doc_lengths.get(doc_id).copied().unwrap_or(1) as f64;
                    let tf_num = (tf as f64) * (self.k1 + 1.0);
                    let tf_denom =
                        (tf as f64) + self.k1 * (1.0 - self.b + self.b * (doc_len / avgdl));
                    let term_score = idf * (tf_num / tf_denom);

                    *scores.entry(doc_id.clone()).or_insert(0.0) += term_score;
                }
            }
        }

        let mut ranked: Vec<(String, f64)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        if ranked.len() > top_k {
            ranked.truncate(top_k);
        }

        ranked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tokenize_code_identifiers() {
        let text = "urn:kervan:artifact:shared-sdk:jwt_verifier.rs JwtVerifier auth-token";
        let tokens = tokenize(text);

        assert!(tokens.contains(&"urn".to_string()));
        assert!(tokens.contains(&"shared-sdk".to_string()));
        assert!(tokens.contains(&"shared".to_string()));
        assert!(tokens.contains(&"sdk".to_string()));
        assert!(tokens.contains(&"jwt_verifier.rs".to_string()));
        assert!(tokens.contains(&"jwt".to_string()));
        assert!(tokens.contains(&"verifier".to_string()));
        assert!(tokens.contains(&"auth".to_string()));
        assert!(tokens.contains(&"token".to_string()));
    }

    #[test]
    fn test_bm25_exact_match_ranks_first() {
        let mut index = BM25Index::new();
        index.insert(
            "doc1",
            "urn:kervan:artifact:auth:jwt_auth.rs JWT authentication verifier",
        );
        index.insert(
            "doc2",
            "urn:kervan:artifact:billing:invoice_pdf.rs PDF generation service",
        );
        index.insert(
            "doc3",
            "urn:kervan:artifact:auth:session_cache.rs Redis session cache",
        );

        let results = index.search("jwt_auth", 10);
        assert!(!results.is_empty());
        assert_eq!(results[0].0, "doc1");

        let auth_results = index.search("session cache", 10);
        assert!(!auth_results.is_empty());
        assert_eq!(auth_results[0].0, "doc3");
    }

    #[test]
    fn test_bm25_remove_document() {
        let mut index = BM25Index::new();
        index.insert("doc1", "test document indexing");
        assert_eq!(index.doc_count(), 1);
        assert!(index.contains("doc1"));

        assert!(index.remove("doc1"));
        assert_eq!(index.doc_count(), 0);
        assert!(!index.contains("doc1"));
        assert!(index.search("test", 10).is_empty());
    }
}

#[cfg(test)]
#[path = "bm25_tokenize_tests.rs"]
mod tokenize_tests;
