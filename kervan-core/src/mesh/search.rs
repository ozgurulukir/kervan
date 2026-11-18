// Federated Omni-Search & Extraction-Guarded Scatter-Gather (Plan 23E)
//
// Invariants:
// 1. Scatters queries across connected peers over authenticated transport.
// 2. Peer records are strictly filtered against requesting peer's allowed_projects.
// 2b. Sensitive-stamped catalog items (min_viewer_tier, #208 W6) surface
//     only for tier-authorized viewers — the mesh TrustTier ranking, the
//     same model the mailbox gate enforces. No parallel ACL.
// 3. Outbound snippets and summaries pass through ExtractionGuard secret scrubbing.
// 4. Heterogeneous search rankings are fused via Reciprocal Rank Fusion (RRF):
//    RRF(d) = \sum \frac{1}{60 + rank(d)}.
// 5. Locality badges and owner public key provenance are preserved in unified hit items.

use super::extraction::ExtractionGuard;
use super::identity::NodeIdentity;
use super::peers::MeshPeer;
use crate::tools::trait_def::ExecutionLocality;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

fn default_search_top_k() -> usize {
    10
}

/// Server-side ceiling on the result count honored for one inbound federated
/// search (issue #448): the requester-chosen `top_k` is clamped so no peer
/// can inflate the answering node's work with an arbitrary count.
pub const MAX_FEDERATED_SEARCH_TOP_K: usize = 50;

/// Parameters for a cross-node federated search scatter query.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FederatedSearchRequest {
    pub query: String,
    #[serde(default)]
    pub categories: Vec<String>, // ["decision", "artifact", "incident", "all"]
    #[serde(default = "default_search_top_k")]
    pub top_k: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_filter: Option<String>,
    /// Scatter-gather correlation id; the peer echoes it in its response so
    /// concurrent queries to the same node resolve to the right caller.
    #[serde(default)]
    pub request_id: String,
}

impl FederatedSearchRequest {
    /// Builds a request stamped with a fresh correlation id.
    pub fn new(
        query: impl Into<String>,
        categories: Vec<String>,
        top_k: usize,
        project_filter: Option<String>,
    ) -> Self {
        Self {
            query: query.into(),
            categories,
            top_k,
            project_filter,
            request_id: format!("search-{}", uuid::Uuid::new_v4()),
        }
    }
}

/// A search item with provenance and locality attribution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UnifiedSearchResultItem {
    pub urn: String,
    pub title: String,
    pub summary: String,
    pub score: f64,
    pub category: String,
    pub project: String,
    pub locality: ExecutionLocality,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_pubkey_fingerprint: Option<String>,
    /// Minimum viewer trust tier (#208 W6): sensitive-stamped catalog hits
    /// carry their gate so the serving node drops them from lower-tier
    /// peers' fleet results. Absent = visible to every paired peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_viewer_tier: Option<String>,
}

/// Bundled response from a single node's local search execution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FederatedSearchResponse {
    /// Echoes [`FederatedSearchRequest::request_id`] for correlation.
    #[serde(default)]
    pub request_id: String,
    pub peer_node_id: String,
    pub peer_alias: String,
    pub results: Vec<UnifiedSearchResultItem>,
    pub execution_ms: u64,
}

/// Reciprocal Rank Fusion (RRF) algorithm merging heterogeneous rankings.
///
/// Formula: RRF(d) = \sum_{m} \frac{1}{60 + rank_m(d)}
pub fn merge_with_rrf(
    result_sets: Vec<Vec<UnifiedSearchResultItem>>,
    limit: usize,
) -> Vec<UnifiedSearchResultItem> {
    const RRF_K: f64 = 60.0;
    let mut score_map: HashMap<String, (f64, UnifiedSearchResultItem)> = HashMap::new();

    for list in result_sets {
        for (rank_0, item) in list.into_iter().enumerate() {
            let rank = (rank_0 + 1) as f64;
            let rrf_boost = 1.0 / (RRF_K + rank);
            let entry = score_map
                .entry(item.urn.clone())
                .or_insert_with(|| (0.0, item));
            entry.0 += rrf_boost;
        }
    }

    let mut merged: Vec<UnifiedSearchResultItem> = score_map
        .into_values()
        .map(|(score, mut item)| {
            item.score = score;
            item
        })
        .collect();

    merged.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if merged.len() > limit {
        merged.truncate(limit);
    }

    merged
}

/// Remote transport dispatcher sending search queries to a connected peer.
#[async_trait]
pub trait FederatedSearchDispatcher: Send + Sync {
    async fn dispatch_search(
        &self,
        target_node_urn: &str,
        request: &FederatedSearchRequest,
    ) -> Result<FederatedSearchResponse, io::Error>;
}

/// Scatter-gather search orchestrator scattering queries across mesh peers.
#[derive(Clone)]
pub struct FederatedSearchScatter {
    identity: NodeIdentity,
    dispatchers: Arc<RwLock<HashMap<String, Arc<dyn FederatedSearchDispatcher>>>>,
}

impl FederatedSearchScatter {
    pub fn new(identity: NodeIdentity) -> Self {
        Self {
            identity,
            dispatchers: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn identity(&self) -> &NodeIdentity {
        &self.identity
    }

    pub async fn register_peer(
        &self,
        node_urn: &str,
        dispatcher: Arc<dyn FederatedSearchDispatcher>,
    ) {
        self.dispatchers
            .write()
            .await
            .insert(node_urn.to_string(), dispatcher);
    }

    pub async fn unregister_peer(&self, node_urn: &str) {
        self.dispatchers.write().await.remove(node_urn);
    }

    pub async fn list_peers(&self) -> Vec<String> {
        self.dispatchers.read().await.keys().cloned().collect()
    }

    /// Scatters the search query to all active peers in parallel with a timeout.
    pub async fn scatter_and_gather(
        &self,
        request: &FederatedSearchRequest,
        timeout: Duration,
    ) -> Vec<FederatedSearchResponse> {
        let peers = {
            let guard = self.dispatchers.read().await;
            guard.clone()
        };

        if peers.is_empty() {
            return Vec::new();
        }

        let mut futures = Vec::new();
        for (node_urn, dispatcher) in peers {
            let req = request.clone();
            let fut = async move {
                match tokio::time::timeout(timeout, dispatcher.dispatch_search(&node_urn, &req))
                    .await
                {
                    Ok(Ok(resp)) => Some(resp),
                    _ => None,
                }
            };
            futures.push(fut);
        }

        futures::future::join_all(futures)
            .await
            .into_iter()
            .flatten()
            .collect()
    }
}

/// Server-side search handler executing extraction-guarded searches for peers.
#[derive(Clone)]
pub struct FederatedSearchHandler {
    identity: NodeIdentity,
    guard: ExtractionGuard,
}

impl FederatedSearchHandler {
    pub fn new(identity: NodeIdentity) -> Self {
        Self {
            identity,
            guard: ExtractionGuard::new(),
        }
    }

    /// Answers a peer's query from already-fetched local candidates: enforces
    /// the peer's project tenant boundary, scrubs secrets from titles and
    /// summaries, stamps remote-locality provenance, and truncates to `top_k`.
    pub fn answer_request(
        &self,
        request: &FederatedSearchRequest,
        peer: &MeshPeer,
        raw_results: Vec<UnifiedSearchResultItem>,
    ) -> FederatedSearchResponse {
        let start = Instant::now();

        // 0. Server-side clamp on the requested result count (issue #448).
        let top_k = request.top_k.min(MAX_FEDERATED_SEARCH_TOP_K);

        // 1. Tenant boundary check on explicit project filter
        if let Some(ref proj) = request.project_filter {
            if !peer.allows_project(proj) {
                return FederatedSearchResponse {
                    request_id: request.request_id.clone(),
                    peer_node_id: self.identity.node_id.clone(),
                    peer_alias: self.identity.alias.clone(),
                    results: Vec::new(),
                    execution_ms: start.elapsed().as_millis() as u64,
                };
            }
        }

        // 2. Filter by peer's allowed projects and scrub secrets
        let mut results = Vec::new();
        for mut item in raw_results {
            if !peer.allows_project(&item.project) {
                continue;
            }

            // 2b. Fleet tier gate (#208 W6): sensitive-stamped items stay
            // absent from lower-tier viewers' results; malformed stamps
            // hide the item (fail closed); and the quarantined Untrusted
            // tier sees nothing, stamp or not — defense in depth under the
            // transport gate that already refuses them. The stamp resolves
            // through the same TrustTier ranking the mailbox gate enforces.
            let gate_metadata = serde_json::json!({
                crate::engine::catalog::federation::tier_gate::MIN_VIEWER_TIER_KEY: item.min_viewer_tier,
            });
            if !crate::engine::catalog::federation::tier_gate::visible_to(
                &gate_metadata,
                peer.trust_tier,
            ) {
                continue;
            }

            // Scrub secret tokens from title and summary
            item.title = self.guard.scrub_text(&item.title);
            item.summary = self.guard.scrub_text(&item.summary);

            // Assign remote locality relative to querying peer
            item.locality = ExecutionLocality::Remote {
                node_urn: self.identity.node_urn.clone(),
                node_alias: self.identity.alias.clone(),
                owner_pubkey_hex: self.identity.node_id.clone(),
            };
            item.owner_pubkey_fingerprint = Some(self.identity.node_id.chars().take(16).collect());

            results.push(item);
            if results.len() >= top_k {
                break;
            }
        }

        FederatedSearchResponse {
            request_id: request.request_id.clone(),
            peer_node_id: self.identity.node_id.clone(),
            peer_alias: self.identity.alias.clone(),
            results,
            execution_ms: start.elapsed().as_millis() as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::peers::TrustTier;

    /// Issue #448: the requested result count is clamped server-side — a
    /// peer asking for a huge top_k still receives at most
    /// `MAX_FEDERATED_SEARCH_TOP_K` scrubbed, tenant-filtered items.
    #[test]
    fn test_answer_request_clamps_top_k_server_side() {
        let identity = NodeIdentity::generate(Some("serving-node".to_string()));
        let handler = FederatedSearchHandler::new(identity.clone());
        let peer = MeshPeer {
            node_id: "p".into(),
            node_urn: "urn:kervan:node:p".into(),
            alias: "p".into(),
            public_key_base64: "k".into(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 0,
            last_seen_at: 0,
            pinned_at: 0,
            allowed_projects: vec!["proj".into()],
            last_seen_seq: 0,
        };
        let raw: Vec<UnifiedSearchResultItem> = (0..200)
            .map(|i| UnifiedSearchResultItem {
                urn: format!("urn:kervan:artifact:proj:{i}"),
                title: format!("item {i}"),
                summary: String::new(),
                score: 1.0,
                category: "artifact".into(),
                project: "proj".into(),
                locality: ExecutionLocality::Local,
                owner_pubkey_fingerprint: None,
                min_viewer_tier: None,
            })
            .collect();
        let request = FederatedSearchRequest::new("q".to_string(), vec![], 10_000, None);
        let response = handler.answer_request(&request, &peer, raw);
        assert_eq!(
            response.results.len(),
            MAX_FEDERATED_SEARCH_TOP_K,
            "an unvalidated top_k must be clamped server-side"
        );
    }
}
