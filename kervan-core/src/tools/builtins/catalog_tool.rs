use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

use crate::engine::catalog::federation::{find_project_by_slug, slug_for_cwd, FederatedCatalog};
use crate::engine::catalog::{CatalogQuery, CatalogStore, IndexCategory, IndexEntry};
use crate::tools::trait_def::*;

/// Hard ceiling on the caller-supplied `limit` (issue #633).
///
/// Every catalog action either truncates a result list with this value or hands
/// it to the hybrid search engine, which multiplies it (`fetch_k = limit * 3`).
/// With `overflow-checks = true` + `panic = "abort"` an unbounded value is a
/// daemon kill, not a bad answer, so it is clamped once at parse time.
const CATALOG_MAX_LIMIT: usize = 200;

/// Parse the caller's `limit`, clamped to `CATALOG_MAX_LIMIT`.
///
/// `default_limit` binds only when the key is absent (or not an unsigned
/// integer), matching the pre-#633 `unwrap_or` semantics; an explicit `0` stays
/// `0`, which every consumer already treats as "no truncation"/"no results".
fn parse_limit(input: &Value, default_limit: Option<usize>) -> Option<usize> {
    input
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| n.min(CATALOG_MAX_LIMIT as u64) as usize)
        .or(default_limit)
}

/// Result budget for `list` on every arm (local, project-scoped and
/// cross-project). The schema promises default 20 / max 200; an explicit `0`
/// stays `0` ("no results") and must not become a one-result list or reopen
/// the unbounded list that #1194 found here.
pub(crate) fn list_limit(input: &Value) -> usize {
    parse_limit(input, Some(20))
        .unwrap_or(20)
        .clamp(0, CATALOG_MAX_LIMIT)
}

/// Built-in tool for querying and discovering registered catalog items
/// (artifacts, skills, prompts, plugins, memory) across projects.
pub struct CatalogTool {
    catalog: Arc<CatalogStore>,
}

impl CatalogTool {
    pub fn new(catalog: Arc<CatalogStore>) -> Self {
        Self { catalog }
    }

    /// The attached federation coordinator, or an ad-hoc one over the user's
    /// project registry for stores that have none attached (one-shot CLI,
    /// in-memory test stores).
    async fn federation_or_fallback(&self, context_cwd: &Path) -> Arc<FederatedCatalog> {
        if let Some(fed) = self.catalog.federation().await {
            return fed;
        }
        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new());
        let local_slug = context_cwd
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("current");
        Arc::new(FederatedCatalog::new(reg).with_local_store(local_slug, (*self.catalog).clone()))
    }
}

/// Strip the caller's workspace cwd (and any leading "./") from a
/// user-supplied path so relative catalog lookups match stored keys.
fn clean_relative_path<'a>(p: &'a str, context_cwd: &Path) -> &'a Path {
    let path_obj = Path::new(p);
    let p1 = path_obj.strip_prefix(context_cwd).unwrap_or(path_obj);
    p1.strip_prefix("./").unwrap_or(p1)
}

/// Serialize an entry with the serving project's slug attached, so
/// cross-project result lists identify where each entry came from.
fn tagged_entry_json(project: &str, entry: &IndexEntry) -> Value {
    let mut v = serde_json::to_value(entry).unwrap_or_default();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("project".to_string(), json!(project));
    }
    v
}

/// The caller-supplied addressing pair, resolved once per call (#963):
/// exactly one variant by construction, so consumers match exhaustively
/// instead of unwrapping an `Option` whose `Some` was guaranteed only by
/// an earlier `require` call. When both `urn` and `path` are supplied,
/// `urn` wins (historical precedence).
#[derive(Clone, Copy, Debug)]
enum CatalogSelector<'a> {
    ByUrn(&'a str),
    ByPath(&'a str),
}

impl<'a> CatalogSelector<'a> {
    fn from_input(input: &'a Value, action: &str) -> Result<Self, ToolError> {
        if let Some(urn) = input.get("urn").and_then(|v| v.as_str()) {
            return Ok(Self::ByUrn(urn));
        }
        if let Some(path) = input.get("path").and_then(|v| v.as_str()) {
            return Ok(Self::ByPath(path));
        }
        Err(ToolError::ExecutionFailed(format!(
            "Action '{action}' requires either 'urn' or 'path' argument"
        )))
    }

    /// Rendering for not-found errors, naming the variant that was tried.
    fn describe(&self) -> String {
        match self {
            Self::ByUrn(urn) => format!("urn: {urn:?}"),
            Self::ByPath(path) => format!("path: {path:?}"),
        }
    }
}

/// Path lookup with the shared normalization rule: strip the caller's cwd
/// (and any leading "./") first, then fall back to the raw path.
async fn find_by_path_in_store(
    catalog: &CatalogStore,
    path: &str,
    workspace_root: &Path,
) -> Option<IndexEntry> {
    match catalog
        .find_by_path(clean_relative_path(path, workspace_root))
        .await
    {
        Some(e) => Some(e),
        None => catalog.find_by_path(Path::new(path)).await,
    }
}

/// Shared `history` tail: optional time-travel specifier resolved to a max
/// sequence on the serving store, then the event records truncated to the
/// limit.
async fn history_payload(
    store: &CatalogStore,
    urn: &str,
    at: Option<&str>,
    limit: usize,
) -> Result<Value, ToolError> {
    let max_seq = match at {
        Some(spec) => {
            let replay = store.state_at(spec).map_err(|e| {
                ToolError::ExecutionFailed(format!("Invalid time-travel specifier '{spec}': {e}"))
            })?;
            Some(replay.info.effective_seq)
        }
        None => None,
    };

    match store.history(urn, max_seq).await {
        Ok(mut records) => {
            if limit > 0 && records.len() > limit {
                records.truncate(limit);
            }
            let count = records.len();
            Ok(json!({
                "urn": urn,
                "count": count,
                "events": records,
            }))
        }
        Err(e) => Err(ToolError::ExecutionFailed(e.to_string())),
    }
}

/// True when the input pins a content sha: such a query is an identity
/// lookup and must stay off the fuzzy hybrid engine.
fn sha_pinned_input(input: &Value) -> bool {
    input
        .get("content_sha256")
        .and_then(|v| v.as_str())
        .is_some()
}

/// Build a keyword/category/limit query from tool input. `default_limit`
/// binds only when the caller omits `limit` entirely. A `content_sha256`
/// input maps 1:1 onto the library's exact-match find-by-sha filter (the
/// sha IS the identity — no prefix or fuzzy interpretation).
fn build_catalog_query(input: &Value, default_limit: Option<usize>) -> CatalogQuery {
    CatalogQuery {
        category: input
            .get("category")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<IndexCategory>().ok()),
        keyword: input
            .get("query")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        content_sha256: input
            .get("content_sha256")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        limit: parse_limit(input, default_limit),
        ..Default::default()
    }
}

/// Execute a catalog action against a single store. `freshness_cwd` is the
/// workspace root used to resolve relative paths and evaluate file freshness:
/// the caller's cwd for local queries, or the target project's root for
/// project-scoped ones.
async fn run_local_action(
    catalog: &CatalogStore,
    action: &str,
    input: &Value,
    freshness_cwd: &Path,
) -> Result<ToolResult, ToolError> {
    match action {
        "get" => {
            let selector = CatalogSelector::from_input(input, "get")?;

            let entry = match selector {
                CatalogSelector::ByUrn(urn_str) => catalog.get(urn_str).await,
                CatalogSelector::ByPath(p) => {
                    find_by_path_in_store(catalog, p, freshness_cwd).await
                }
            };

            match entry {
                Some(item) => Ok(ToolResult {
                    data: serde_json::to_value(&item).unwrap_or_default(),
                    is_error: false,
                }),
                None => Err(ToolError::ExecutionFailed(format!(
                    "Catalog item not found ({})",
                    selector.describe()
                ))),
            }
        }
        "list" => {
            let cat_str = input.get("category").and_then(|v| v.as_str());
            let entries = if let Some(cs) = cat_str {
                match cs.parse::<IndexCategory>() {
                    Ok(cat) => catalog.list_category(cat).await,
                    Err(e) => return Err(ToolError::ExecutionFailed(e.to_string())),
                }
            } else {
                catalog.list_all().await
            };
            // #1194: the documented default/max applies even to a bare list
            // and to an explicit `limit`, on local and project-scoped arms.
            let budget = list_limit(input);
            let entries: Vec<_> = entries.into_iter().take(budget).collect();

            Ok(ToolResult {
                data: serde_json::to_value(&entries).unwrap_or_default(),
                is_error: false,
            })
        }
        "status" | "freshness" => {
            let selector = CatalogSelector::from_input(input, action)?;

            let status = match selector {
                CatalogSelector::ByUrn(urn_str) => {
                    catalog.check_freshness(urn_str, freshness_cwd, None).await
                }
                CatalogSelector::ByPath(p) => {
                    match catalog
                        .find_freshness_by_path(
                            clean_relative_path(p, freshness_cwd),
                            freshness_cwd,
                            None,
                        )
                        .await
                    {
                        Some(s) => Some(s),
                        None => {
                            catalog
                                .find_freshness_by_path(Path::new(p), freshness_cwd, None)
                                .await
                        }
                    }
                }
            };

            match status {
                Some(st) => Ok(ToolResult {
                    data: json!({
                        "status": st,
                        "is_fresh": st.is_fresh()
                    }),
                    is_error: false,
                }),
                None => Err(ToolError::ExecutionFailed(format!(
                    "Catalog item not found ({})",
                    selector.describe()
                ))),
            }
        }
        "history" => {
            let selector = CatalogSelector::from_input(input, "history")?;
            let at = input.get("at").and_then(|v| v.as_str());
            let limit = parse_limit(input, Some(20)).unwrap_or(20);

            let target_urn = match selector {
                CatalogSelector::ByUrn(urn_str) => urn_str.to_string(),
                CatalogSelector::ByPath(p) => find_by_path_in_store(catalog, p, freshness_cwd)
                    .await
                    .map(|e| e.urn)
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(format!(
                            "Catalog item not found ({})",
                            selector.describe()
                        ))
                    })?,
            };

            let data = history_payload(catalog, &target_urn, at, limit).await?;
            Ok(ToolResult {
                data,
                is_error: false,
            })
        }
        "why" => {
            let selector = CatalogSelector::from_input(input, "why")?;
            let at = input.get("at").and_then(|v| v.as_str());

            let target_urn = match selector {
                CatalogSelector::ByUrn(urn_str) => urn_str.to_string(),
                CatalogSelector::ByPath(p) => find_by_path_in_store(catalog, p, freshness_cwd)
                    .await
                    .map(|e| e.urn)
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(format!(
                            "Catalog item not found ({})",
                            selector.describe()
                        ))
                    })?,
            };

            match catalog.why(&target_urn, at).await {
                Ok(explanation) => Ok(ToolResult {
                    data: serde_json::to_value(&explanation).unwrap_or_default(),
                    is_error: false,
                }),
                Err(e) => Err(ToolError::ExecutionFailed(e.to_string())),
            }
        }
        // Default: keyword or hybrid search
        _ => {
            let limit = parse_limit(input, Some(20)).unwrap_or(20);
            // A sha-pinned query must stay on the exact-match structured
            // path: the hybrid engine matches keywords fuzzily and would
            // silently widen the identity lookup.
            let use_hybrid = !sha_pinned_input(input)
                && (input
                    .get("hybrid")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || catalog
                        .search_engine()
                        .map(|e| e.is_enabled())
                        .unwrap_or(false));

            if use_hybrid {
                if let Some(engine) = catalog.search_engine() {
                    let kw = input
                        .get("query")
                        .or_else(|| input.get("keyword"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let proj_slug = catalog.project_slug().await;
                    let results = engine.search(kw, proj_slug.as_deref(), limit).await;
                    return Ok(ToolResult {
                        data: serde_json::to_value(&results).unwrap_or_default(),
                        is_error: false,
                    });
                }
            }

            let query = build_catalog_query(input, Some(limit));

            let results = catalog.query(&query).await;
            Ok(ToolResult {
                data: serde_json::to_value(&results).unwrap_or_default(),
                is_error: false,
            })
        }
    }
}

/// Resolve a relative path across the fleet: the clean-then-fallback lookup
/// over every registered store. Returns the serving store, the entry, the
/// owning project's workspace root (the freshness evaluation root), and its
/// display slug.
async fn resolve_path_across_fleet(
    fed: &Arc<FederatedCatalog>,
    path: &str,
    context_cwd: &Path,
) -> Result<(CatalogStore, IndexEntry, std::path::PathBuf, String), ToolError> {
    let clean_p = clean_relative_path(path, context_cwd);
    let (store, entry, project_root) = fed.find_by_path_across(clean_p).await.ok_or_else(|| {
        ToolError::ExecutionFailed(format!("Catalog item not found (path: {path:?})"))
    })?;
    let project = slug_for_cwd(&project_root.to_string_lossy(), "unknown");
    Ok((store, entry, project_root, project))
}

/// Execute a catalog action across every registered fleet project store,
/// merging and labeling results per project.
async fn run_cross_project_action(
    fed: &Arc<FederatedCatalog>,
    action: &str,
    input: &Value,
    context_cwd: &Path,
) -> Result<ToolResult, ToolError> {
    match action {
        "get" => {
            let selector = CatalogSelector::from_input(input, "get")?;

            let (entry, project) = match selector {
                CatalogSelector::ByUrn(urn_str) => {
                    let entry = fed.get(urn_str).await.ok_or_else(|| {
                        ToolError::ExecutionFailed(format!(
                            "Catalog item not found (urn: {:?})",
                            urn_str
                        ))
                    })?;
                    let project =
                        crate::engine::catalog::federation::extract_project_from_urn(urn_str)
                            .unwrap_or_else(|_| "unknown".to_string());
                    (entry, project)
                }
                CatalogSelector::ByPath(p) => {
                    let (_, entry, _, project) =
                        resolve_path_across_fleet(fed, p, context_cwd).await?;
                    (entry, project)
                }
            };

            Ok(ToolResult {
                data: tagged_entry_json(&project, &entry),
                is_error: false,
            })
        }
        "status" | "freshness" => {
            let selector = CatalogSelector::from_input(input, action)?;

            let status = match selector {
                CatalogSelector::ByUrn(urn_str) => fed.check_freshness(urn_str).await,
                CatalogSelector::ByPath(p) => {
                    let (store, entry, project_root, _) =
                        resolve_path_across_fleet(fed, p, context_cwd).await?;
                    Some(
                        store
                            .check_freshness_local(&entry, &project_root, None)
                            .await,
                    )
                }
            };

            match status {
                Some(st) => Ok(ToolResult {
                    data: json!({
                        "status": st,
                        "is_fresh": st.is_fresh()
                    }),
                    is_error: false,
                }),
                None => Err(ToolError::ExecutionFailed(format!(
                    "Catalog item not found ({})",
                    selector.describe()
                ))),
            }
        }
        "history" => {
            let selector = CatalogSelector::from_input(input, "history")?;
            let at = input.get("at").and_then(|v| v.as_str());
            let limit = parse_limit(input, Some(20)).unwrap_or(20);

            let (store, target_urn) = match selector {
                CatalogSelector::ByUrn(urn_str) => {
                    let (store, entry) = fed.resolve_urn(urn_str).await.map_err(|e| {
                        ToolError::ExecutionFailed(format!(
                            "Catalog item not found (urn: {:?}): {}",
                            urn_str, e
                        ))
                    })?;
                    (store, entry.urn)
                }
                CatalogSelector::ByPath(p) => {
                    let (store, entry, _, _) =
                        resolve_path_across_fleet(fed, p, context_cwd).await?;
                    (store, entry.urn)
                }
            };

            let data = history_payload(&store, &target_urn, at, limit).await?;
            Ok(ToolResult {
                data,
                is_error: false,
            })
        }
        "why" => {
            let selector = CatalogSelector::from_input(input, "why")?;
            let at = input.get("at").and_then(|v| v.as_str());

            let target_urn = match selector {
                CatalogSelector::ByUrn(urn_str) => urn_str.to_string(),
                CatalogSelector::ByPath(p) => {
                    let (_, entry, _, _) = resolve_path_across_fleet(fed, p, context_cwd).await?;
                    entry.urn
                }
            };

            match fed.why(&target_urn, at).await {
                Ok(explanation) => Ok(ToolResult {
                    data: serde_json::to_value(&explanation).unwrap_or_default(),
                    is_error: false,
                }),
                Err(e) => Err(ToolError::ExecutionFailed(e.to_string())),
            }
        }
        // Default + 'list': merged, project-labeled result list across stores.
        // #1194: `list` now carries the same default 20 / max 200 budget as
        // the local arm instead of being unbounded by design.
        _ => {
            let query = build_catalog_query(input, Some(20));

            let limit = list_limit(input);
            // Same exact-match guard as the local action: a sha-pinned
            // query never rides the fuzzy hybrid engine.
            let use_hybrid = action == "search"
                && !sha_pinned_input(input)
                && (input
                    .get("hybrid")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || fed
                        .local_store()
                        .and_then(|s| s.search_engine())
                        .map(|e| e.is_enabled())
                        .unwrap_or(false));

            if use_hybrid {
                if let Some(engine) = fed.local_store().and_then(|s| s.search_engine()) {
                    let kw = input
                        .get("query")
                        .or_else(|| input.get("keyword"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let results = engine.search(kw, None, limit).await;
                    return Ok(ToolResult {
                        data: serde_json::to_value(&results).unwrap_or_default(),
                        is_error: false,
                    });
                }
            }

            let tagged = fed.query_all(&query).await;
            // `query_all` truncates when the store query honors the limit;
            // bound here as well so every arm is safe even for a store that
            // does not (e.g. an in-memory test double).
            let tagged: Vec<_> = tagged.into_iter().take(limit).collect();
            let data: Vec<Value> = tagged
                .iter()
                .map(|(project, entry)| tagged_entry_json(project, entry))
                .collect();
            Ok(ToolResult {
                data: json!(data),
                is_error: false,
            })
        }
    }
}

#[async_trait]
impl Tool for CatalogTool {
    fn name(&self) -> &str {
        "CatalogTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["catalog_search", "catalog_get", "catalog"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "action": {
                    "type": "string",
                    "enum": ["search", "get", "list", "status", "freshness", "history", "why", "fleet"],
                    "description": "Action: 'search' (keyword search), 'get' (by URN/path), 'list' (all in category), 'status'/'freshness' (inspect freshness and staleness details), 'history' (view event lineage), 'why' (diagnose causal staleness root causes), or 'fleet' (inspect fleet deliverable health across all workspaces)"
                },
                "query": {
                    "type": "string",
                    "description": "Keyword to search for in item names or paths"
                },
                "category": {
                    "type": "string",
                    "enum": ["artifact", "skill", "prompt", "plugin", "memory"],
                    "description": "Optional category filter"
                },
                "project": {
                    "type": "string",
                    "description": "Optional target project slug: routes the whole query to that registered project's catalog store (takes precedence over cross_project when both are given)"
                },
                "cross_project": {
                    "type": "boolean",
                    "description": "When true, searches or resolves across all fleet workspaces and labels each result with its serving project"
                },
                "hybrid": {
                    "type": "boolean",
                    "description": "When true, enables hybrid BM25 + dense vector semantic search with RRF ranking (Plan 21)"
                },
                "content_sha256": {
                    "type": "string",
                    "description": "Optional EXACT-MATCH content filter (for 'search'): returns only entries whose immutable bytes hash to this sha-256 hex digest — e.g. a sha256 taken from a CAS deliverables manifest. Identity lookup, never prefix or fuzzy"
                },
                "urn": {
                    "type": "string",
                    "description": "Specific URN to inspect (for 'get', 'status', 'freshness', 'history', or 'why')"
                },
                "path": {
                    "type": "string",
                    "description": "Specific relative or workspace path to look up (for 'get', 'status', 'freshness', 'history', or 'why')"
                },
                "at": {
                    "type": "string",
                    "description": "Optional sequence number or RFC 3339 timestamp for historical time-travel analysis (for 'why' or 'history')"
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of results to return (default 20, max 200)"
                }
            })),
            required: None,
            description: Some(
                "Search and discover artifacts, skills, prompts, plugins, and memory in the Kervan catalog"
                    .to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        "Search and discover artifacts, skills, prompts, plugins, and memory in the Kervan catalog across local and fleet workspaces. \
         Use action 'search' to find items by keyword, 'get' to inspect an entry by URN or relative path, \
         'list' to view all registered items within a category, 'status' / 'freshness' to check real-time \
         freshness and staleness, 'history' to review historical lifecycle events, 'why' to analyze \
         the causal invalidation chain and root cause of stale deliverables, or 'fleet' to inspect \
         deliverable health across all registered fleet workspaces. Holding a sha from a CAS \
         deliverables manifest, pass `content_sha256` on action 'search' to resolve the artifact \
         by its immutable-bytes digest (exact match: urn, path, origin, provenance). \
         Specify 'cross_project: true' or 'project: <slug>' for multi-workspace queries."
            .to_string()
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    async fn call(
        &self,
        input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let action = input
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("search");

        if action == "fleet" {
            let fed = self.federation_or_fallback(&_context.cwd).await;
            let report = fed.fleet_status().await.map_err(|e| {
                ToolError::ExecutionFailed(format!("Failed to retrieve fleet status: {}", e))
            })?;
            return Ok(ToolResult {
                data: json!({
                    "summary": report.render_text(),
                    "report": report
                }),
                is_error: false,
            });
        }

        // Route the whole query to one registered project's store.
        let project_param = input
            .get("project")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(slug) = project_param {
            let fed = self.federation_or_fallback(&_context.cwd).await;
            let projects = fed.registry().list().await;
            let entry = find_project_by_slug(&projects, &slug).ok_or_else(|| {
                ToolError::ExecutionFailed(format!(
                    "Cannot resolve project '{}' in the workspace registry (~/.kervan/projects.json). Use ProjectTool(operation: \"list\") to inspect available fleet workspaces.",
                    slug
                ))
            })?;
            let store = fed.get_store_for_project(&entry.id).await.map_err(|e| {
                ToolError::ExecutionFailed(format!(
                    "Cannot open catalog store for project '{}': {}",
                    slug, e
                ))
            })?;
            return run_local_action(&store, action, &input, Path::new(&entry.cwd)).await;
        }

        // Fan the query out over every registered project's store.
        let cross_project = input
            .get("cross_project")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if cross_project {
            let fed = self.federation_or_fallback(&_context.cwd).await;
            return run_cross_project_action(&fed, action, &input, &_context.cwd).await;
        }

        run_local_action(&self.catalog, action, &input, &_context.cwd).await
    }
}

#[cfg(test)]
#[path = "catalog_tool_tests.rs"]
mod tests;
