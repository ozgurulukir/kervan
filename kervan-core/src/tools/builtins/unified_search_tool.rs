use async_trait::async_trait;
use futures::stream::{self, StreamExt};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::catalog::federation::fleet_query::FLEET_IO_CONCURRENCY;
use crate::engine::catalog::federation::{locate_catalog_db, slug_for_cwd};
use crate::engine::catalog::store::FleetVisibility;
use crate::engine::catalog::CatalogStore;
use crate::engine::memory::search::query_terms;
use crate::engine::memory::{MemoryCategory, MemoryStore, MemoryStoreRegistry};
use crate::engine::projects::ProjectRegistry;
use crate::tools::trait_def::*;

pub use super::unified_search_types::{
    classify_memory_entry, format_unified_summary, match_deliverable_entry, UnifiedSearchHit,
};

const DEFAULT_LIMIT: usize = 5;

/// Omni-discovery tool bridging long-term memory, architectural decisions,
/// episodic incidents, and fleet catalog deliverables into a single unified search surface.
pub struct UnifiedSearchTool {
    memory_store: Arc<MemoryStore>,
    catalog_store: Option<Arc<CatalogStore>>,
    project_registry: Option<Arc<ProjectRegistry>>,
    mesh_scatter: Option<Arc<crate::mesh::search::FederatedSearchScatter>>,
    /// When set, local memory search reads the store scoped to the calling
    /// session's cwd (#571) instead of the daemon-wide store.
    store_registry: Option<Arc<MemoryStoreRegistry>>,
}

impl UnifiedSearchTool {
    pub fn new(
        memory_store: Arc<MemoryStore>,
        catalog_store: Option<Arc<CatalogStore>>,
        project_registry: Option<Arc<ProjectRegistry>>,
    ) -> Self {
        Self {
            memory_store,
            catalog_store,
            project_registry,
            mesh_scatter: None,
            store_registry: None,
        }
    }

    pub fn with_mesh_scatter(
        mut self,
        scatter: Arc<crate::mesh::search::FederatedSearchScatter>,
    ) -> Self {
        self.mesh_scatter = Some(scatter);
        self
    }

    /// Resolve local memory reads from the live per-project registry, keyed by
    /// the calling session's cwd. Without a registry the fixed store is used.
    pub fn with_store_registry(mut self, registry: Arc<MemoryStoreRegistry>) -> Self {
        self.store_registry = Some(registry);
        self
    }

    fn memory_store_for(&self, cwd: &Path) -> Arc<MemoryStore> {
        match &self.store_registry {
            Some(registry) if !cwd.as_os_str().is_empty() => registry.store_for(cwd),
            _ => Arc::clone(&self.memory_store),
        }
    }

    /// Executes the local search layers for an inbound federated query and
    /// maps hits into wire items. Runs cross-project so the answering node
    /// serves every project it holds; the requesting peer's tenant boundary
    /// filters per item downstream (`FederatedSearchHandler::answer_request`).
    pub async fn local_federated_results(
        &self,
        request: &crate::mesh::search::FederatedSearchRequest,
    ) -> Vec<crate::mesh::search::UnifiedSearchResultItem> {
        let local_project = self.resolve_local_project().await;
        let categories = &request.categories;
        let wants = |names: &[&str]| {
            categories.is_empty()
                || categories.iter().any(|c| c == "all")
                || categories.iter().any(|c| names.contains(&c.as_str()))
        };
        let memory_wanted = wants(&["memory", "decision", "incident"]);
        let deliverable_wanted = wants(&["deliverable", "artifact"]);

        let mut hits = if memory_wanted {
            // Inbound federated queries have no session cwd of their own; serve
            // them from the daemon-wide store.
            self.search_memory_layer(
                &self.memory_store,
                &request.query,
                "all",
                true,
                request.top_k,
                &local_project,
            )
            .await
            .0
        } else {
            Vec::new()
        };
        if deliverable_wanted {
            let mut deliverable_hits = self
                .search_deliverable_layer(&request.query, true, request.top_k, &local_project)
                .await;
            // A local-only workspace never serves its own entries to remote
            // peers; foreign local-only workspaces are skipped inside the
            // cross-project scan. Use the shared LocalOnly decision.
            let mut local_only = std::collections::HashMap::new();
            for h in &deliverable_hits {
                if !local_only.contains_key(&h.project) {
                    let hidden = self.is_project_local_only(&h.project, &local_project).await;
                    local_only.insert(h.project.clone(), hidden);
                }
            }
            deliverable_hits.retain(|h| !local_only.get(&h.project).copied().unwrap_or(false));
            hits.extend(deliverable_hits);
        }
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits.truncate(request.top_k);
        hits.iter().map(|h| h.into()).collect()
    }

    async fn resolve_local_project(&self) -> String {
        if let Some(ref cat) = self.catalog_store {
            cat.project_slug()
                .await
                .unwrap_or_else(|| "local".to_string())
        } else {
            "local".to_string()
        }
    }

    /// Single source of truth for the LocalOnly decision across every search
    /// surface. A project is local-only when the live catalog store (for the
    /// local project) reports `LocalOnly` at runtime, or its workspace config
    /// carries the opt-out override. This can only hide a project, never widen
    /// its exposure.
    async fn is_project_local_only(&self, project: &str, local_project: &str) -> bool {
        if project.eq_ignore_ascii_case(local_project) {
            if let Some(ref cat) = self.catalog_store {
                if cat.fleet_visibility() == FleetVisibility::LocalOnly {
                    return true;
                }
            }
        }
        if let Some(ref reg) = self.project_registry {
            for p in reg.list().await {
                let p_slug = slug_for_cwd(&p.cwd, &p.id);
                if (p_slug.eq_ignore_ascii_case(project) || p.id.eq_ignore_ascii_case(project))
                    && crate::config::workspace_fleet_visibility_override(std::path::Path::new(
                        &p.cwd,
                    )) == Some(FleetVisibility::LocalOnly)
                {
                    return true;
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    async fn search_memory_layer(
        &self,
        store: &Arc<MemoryStore>,
        query: &str,
        scope: &str,
        cross_project: bool,
        limit: usize,
        local_project: &str,
    ) -> (Vec<UnifiedSearchHit>, Vec<String>) {
        let cat_filter = if scope == "decision" {
            Some(MemoryCategory::Decision)
        } else {
            None
        };
        let incident_only = scope == "incident";

        let local_scored = store
            .search_scored(query, cat_filter.clone(), incident_only, limit * 2)
            .await;

        let mut all_hits = Vec::new();
        let mut local_ids = Vec::new();

        for (score, entry) in local_scored {
            let mut hit = classify_memory_entry(&entry, local_project);
            hit.score = score;
            local_ids.push(entry.id);
            all_hits.push(hit);
        }

        if cross_project {
            if let Some(ref reg) = self.project_registry {
                let foreign_hits = stream::iter(reg.list().await)
                    .map(|p| {
                        let cat_filter = cat_filter.clone();
                        async move {
                            let foreign_slug = slug_for_cwd(&p.cwd, &p.id);
                            if foreign_slug.eq_ignore_ascii_case(local_project)
                                || self
                                    .is_project_local_only(&foreign_slug, local_project)
                                    .await
                            {
                                return Vec::new();
                            }
                            let mem_path =
                                PathBuf::from(&p.cwd).join(".kervan").join("memory.jsonl");
                            if !mem_path.is_file() {
                                return Vec::new();
                            }
                            let foreign_store = MemoryStore::load_with_path(mem_path);
                            foreign_store
                                .search_scored(query, cat_filter, incident_only, limit)
                                .await
                                .into_iter()
                                .map(|(score, entry)| {
                                    let mut hit = classify_memory_entry(&entry, &foreign_slug);
                                    hit.score = score;
                                    hit
                                })
                                .collect()
                        }
                    })
                    .buffered(FLEET_IO_CONCURRENCY)
                    .collect::<Vec<_>>()
                    .await;
                all_hits.extend(foreign_hits.into_iter().flatten());
            }
        }

        (all_hits, local_ids)
    }

    async fn search_deliverable_layer(
        &self,
        query: &str,
        cross_project: bool,
        limit: usize,
        local_project: &str,
    ) -> Vec<UnifiedSearchHit> {
        let terms = query_terms(query);
        let mut del_hits = Vec::new();

        if let Some(ref cat) = self.catalog_store {
            if let Some(engine) = cat.search_engine() {
                if engine.is_enabled() {
                    let proj_filter = if cross_project {
                        None
                    } else {
                        cat.project_slug().await
                    };
                    let d_results = engine
                        .search(query, proj_filter.as_deref(), limit * 2)
                        .await;
                    for item in d_results {
                        let snippet = item
                            .excerpt_snippet
                            .or(item.description)
                            .unwrap_or_else(|| item.path.clone());
                        del_hits.push(UnifiedSearchHit {
                            kind: "deliverable".to_string(),
                            badge: "[DELIVERABLE]".to_string(),
                            title: item.name,
                            project: item.project,
                            reference: item.urn,
                            score: item.score,
                            snippet,
                            freshness_badge: Some(item.freshness_badge),
                            is_fresh: Some(item.is_fresh),
                            locality: ExecutionLocality::Local,
                            owner_pubkey_fingerprint: None,
                            metadata: json!({"category": item.category, "path": item.path}),
                        });
                    }

                    // Enforce LocalOnly on cross-project/federated hits only.
                    // A local agent must still see its own deliverables even
                    // when the store is configured LocalOnly.
                    if cross_project {
                        let mut local_only = std::collections::HashMap::new();
                        for h in &del_hits {
                            if !local_only.contains_key(&h.project) {
                                let hidden =
                                    self.is_project_local_only(&h.project, local_project).await;
                                local_only.insert(h.project.clone(), hidden);
                            }
                        }
                        del_hits.retain(|h| !local_only.get(&h.project).copied().unwrap_or(false));
                    }
                }
            }

            // Fallback to local catalog store scan if hybrid engine yielded no hits
            if del_hits.is_empty() {
                let guard = cat.state().read().await;
                for entry in guard.entries.values() {
                    if let Some(hit) = match_deliverable_entry(entry, &terms, local_project) {
                        del_hits.push(hit);
                    }
                }
            }
        }

        // Cross-project deliverable discovery
        if cross_project {
            if let Some(ref reg) = self.project_registry {
                let foreign_hits = stream::iter(reg.list().await)
                    .map(|p| {
                        let terms = &terms;
                        async move {
                            let foreign_slug = slug_for_cwd(&p.cwd, &p.id);
                            if foreign_slug.eq_ignore_ascii_case(local_project) {
                                return Vec::new();
                            }
                            let Some(db_path) = locate_catalog_db(Path::new(&p.cwd)) else {
                                return Vec::new();
                            };
                            // A foreign workspace's LocalOnly opt-out hides it
                            // from every fleet surface (shared LocalOnly decision).
                            if self
                                .is_project_local_only(&foreign_slug, local_project)
                                .await
                            {
                                return Vec::new();
                            }
                            let Ok(foreign_store) = CatalogStore::open_read_only(&db_path).await
                            else {
                                return Vec::new();
                            };
                            let guard = foreign_store.state().read().await;
                            guard
                                .entries
                                .values()
                                .filter_map(|e| match_deliverable_entry(e, terms, &foreign_slug))
                                .collect()
                        }
                    })
                    .buffered(FLEET_IO_CONCURRENCY)
                    .collect::<Vec<_>>()
                    .await;
                del_hits.extend(foreign_hits.into_iter().flatten());
            }
        }

        del_hits
    }
}

#[async_trait]
impl Tool for UnifiedSearchTool {
    fn name(&self) -> &str {
        "UnifiedSearchTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["unified_search", "omni_search"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "query": {
                    "type": "string",
                    "description": "Keywords or natural language intent to search across memory, decisions, incidents, and catalog deliverables"
                },
                "scope": {
                    "type": "string",
                    "enum": ["all", "memory", "deliverable", "decision", "incident", "mesh"],
                    "description": "Search facet filter: 'all' (default), 'memory', 'deliverable', 'decision', 'incident', or 'mesh' for fleet-wide federated search"
                },
                "mesh_scope": {
                    "type": "string",
                    "enum": ["local", "mesh", "all"],
                    "description": "Federated search boundary: 'local' (machine only), 'mesh' (remote connected peers only), or 'all' (fused local and mesh peers)"
                },
                "cross_project": {
                    "type": "boolean",
                    "description": "When true, searches across all registered workspaces in the fleet. When false (default), restricts to the local project"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of results to return (1-20, default 5)"
                }
            })),
            required: Some(vec!["query".to_string()]),
            description: Some(
                "Unified omni-discovery search across long-term memory, architectural decisions, episodic incidents, and catalog deliverables"
                    .to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        "Search across both cognitive memory (facts, preferences, architectural ADR decisions, and episodic incidents) \
         and fleet catalog deliverables (code assets, API specifications, and RFCs) in a single call. \
         Use scope ('all', 'memory', 'deliverable', 'decision', 'incident', 'mesh') to narrow results when desired, \
         or mesh_scope ('local', 'mesh', 'all') to query connected fleet mesh nodes."
            .to_string()
    }

    // A local-memory hit records a decay recall boost, which rewrites
    // memory.jsonl. Declaring this a read-only lookup would let headless
    // engines bypass the permission gate for a real state write (#1222 review).
    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }

    // The recall write is a read-modify-write of the whole memory store;
    // parallel calls can lose boosts even though retrieval itself is safe.
    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let memory_store = self.memory_store_for(&context.cwd);
        let query = input
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing required 'query' parameter".into()))?
            .trim();

        if query.is_empty() {
            return Ok(ToolResult {
                data: json!({
                    "results": [],
                    "count": 0,
                    "query": query,
                    "note": "Empty query. Provide keywords or conceptual intent to search."
                }),
                is_error: false,
            });
        }

        let scope = input.get("scope").and_then(|v| v.as_str()).unwrap_or("all");
        let mesh_scope = input
            .get("mesh_scope")
            .and_then(|v| v.as_str())
            .unwrap_or(if scope == "mesh" { "mesh" } else { "all" });
        let cross_project = input
            .get("cross_project")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let limit = input
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|l| (l as usize).clamp(1, 20))
            .unwrap_or(DEFAULT_LIMIT);

        // Mesh leg activation: an explicit mesh request must fail loud when
        // the mesh leg cannot run — never silently degrade to local-only.
        // An explicit mesh_scope of "local" keeps prior local-only behavior.
        let explicit_mesh = mesh_scope == "mesh" || (scope == "mesh" && mesh_scope != "local");
        let fuse_mesh = mesh_scope == "all";
        let mesh_peer_count = match self.mesh_scatter.as_ref() {
            Some(scatter) => scatter.list_peers().await.len(),
            None => 0,
        };
        let (search_mesh, mut mesh_status) = if self.mesh_scatter.is_none() {
            if explicit_mesh {
                return Err(ToolError::ExecutionFailed(
                    "mesh search requested but fleet mesh is disabled on this node \
                     (config: mesh.enabled); no remote search was performed"
                        .to_string(),
                ));
            }
            (
                false,
                "mesh_unavailable: fleet mesh is disabled on this node (config: mesh.enabled)"
                    .to_string(),
            )
        } else if mesh_peer_count == 0 {
            if explicit_mesh {
                return Err(ToolError::ExecutionFailed(
                    "mesh search requested but no mesh peers are currently connected; \
                     pair a peer first (kervan mesh pair) or use a local scope"
                        .to_string(),
                ));
            }
            (
                false,
                "mesh_unavailable: no mesh peers are currently connected".to_string(),
            )
        } else {
            (explicit_mesh || fuse_mesh, String::new())
        };

        let search_local = mesh_scope != "mesh";
        let local_project = self.resolve_local_project().await;

        let search_memory =
            search_local && matches!(scope, "all" | "memory" | "decision" | "incident");
        let search_deliverables = search_local && matches!(scope, "all" | "deliverable");

        // 1. Parallel execution: Memory Search, Deliverable Search, and Mesh Scatter Search
        let memory_fut = async {
            if search_memory {
                self.search_memory_layer(
                    &memory_store,
                    query,
                    scope,
                    cross_project,
                    limit,
                    &local_project,
                )
                .await
            } else {
                (Vec::new(), Vec::new())
            }
        };

        let deliverable_fut = async {
            if search_deliverables {
                self.search_deliverable_layer(query, cross_project, limit, &local_project)
                    .await
            } else {
                Vec::new()
            }
        };

        let mesh_fut = async {
            if search_mesh {
                if let Some(ref scatter) = self.mesh_scatter {
                    let req = crate::mesh::search::FederatedSearchRequest::new(
                        query.to_string(),
                        if scope == "mesh" || scope == "all" {
                            vec!["all".to_string()]
                        } else {
                            vec![scope.to_string()]
                        },
                        limit * 2,
                        if cross_project {
                            None
                        } else {
                            Some(local_project.clone())
                        },
                    );
                    scatter
                        .scatter_and_gather(&req, std::time::Duration::from_secs(5))
                        .await
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        };

        let ((mem_hits, local_mem_ids), del_hits, mesh_responses) =
            tokio::join!(memory_fut, deliverable_fut, mesh_fut);

        if search_mesh {
            mesh_status = format!(
                "ok: {} of {} connected mesh peers responded",
                mesh_responses.len(),
                mesh_peer_count
            );
        }

        // 2. Combine results (applying RRF if mesh results are present)
        let combined = if !mesh_responses.is_empty() {
            let mut result_sets = Vec::new();
            if search_local {
                let mut local_combined = Vec::with_capacity(mem_hits.len() + del_hits.len());
                local_combined.extend(mem_hits);
                local_combined.extend(del_hits);
                local_combined.sort_by(|a, b| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                let local_items: Vec<crate::mesh::search::UnifiedSearchResultItem> =
                    local_combined.iter().map(|h| h.into()).collect();
                result_sets.push(local_items);
            }
            for resp in mesh_responses {
                result_sets.push(resp.results);
            }
            let merged_items = crate::mesh::search::merge_with_rrf(result_sets, limit);
            merged_items.iter().map(|item| item.into()).collect()
        } else {
            let mut local_combined = Vec::with_capacity(mem_hits.len() + del_hits.len());
            local_combined.extend(mem_hits);
            local_combined.extend(del_hits);
            local_combined.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            if local_combined.len() > limit {
                local_combined.truncate(limit);
            }
            local_combined
        };

        // 3. Record recall boost for local memory entries in the final result set
        let final_local_recalled: Vec<String> = combined
            .iter()
            .filter_map(|hit| {
                if hit.reference.starts_with("memory:") {
                    let id = hit.reference.strip_prefix("memory:").unwrap_or("");
                    if local_mem_ids.iter().any(|lid| lid == id) {
                        return Some(id.to_string());
                    }
                }
                None
            })
            .collect();

        if !final_local_recalled.is_empty() {
            let decay_cfg = memory_store.decay_config();
            memory_store
                .record_recall(&final_local_recalled, &decay_cfg)
                .await;
        }

        let summary = format_unified_summary(query, &combined);

        Ok(ToolResult {
            data: json!({
                "query": query,
                "scope": scope,
                "mesh_scope": mesh_scope,
                "mesh_status": mesh_status,
                "count": combined.len(),
                "results": combined,
                "summary": summary,
            }),
            is_error: false,
        })
    }
}
