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
        // A bare `list` stays unbounded like the local action; `search`
        // defaults to 20.
        _ => {
            let default_limit = if action == "list" { None } else { Some(20) };
            let query = build_catalog_query(input, default_limit);

            let limit = query.limit.unwrap_or(20);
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
mod tests {
    use super::*;
    use crate::engine::catalog::{IndexCategory, IndexEntry, Provenance};
    use chrono::Utc;
    use std::path::PathBuf;

    // #963: the selector is exhaustive by construction — urn wins when
    // both are supplied, and neither-supplied is a typed error carrying
    // the historical message, never a panic.
    #[test]
    fn catalog_selector_precedence_and_missing_pair_error() {
        let both = json!({"urn": "urn:kervan:x", "path": "a/b.md"});
        match CatalogSelector::from_input(&both, "get").unwrap() {
            CatalogSelector::ByUrn(urn) => assert_eq!(urn, "urn:kervan:x"),
            other => panic!("urn must win, got {}", other.describe()),
        }
        let path_only = json!({"path": "a/b.md"});
        match CatalogSelector::from_input(&path_only, "why").unwrap() {
            CatalogSelector::ByPath(p) => assert_eq!(p, "a/b.md"),
            other => panic!("path expected, got {}", other.describe()),
        }
        let err = CatalogSelector::from_input(&json!({}), "history").unwrap_err();
        match err {
            ToolError::ExecutionFailed(msg) => {
                assert_eq!(
                    msg,
                    "Action 'history' requires either 'urn' or 'path' argument"
                );
            }
            other => panic!("expected ExecutionFailed, got {other:?}"),
        }
    }

    struct NoopProgress;

    #[async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
    }

    fn make_test_context() -> ToolContext {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        ToolContext {
            cwd: PathBuf::from("/tmp"),
            model: "test-model".to_string(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    // Regression (issue #633): `limit` came straight from the tool input and
    // rode into the hybrid engine's `fetch_k = limit * 3`, so `u64::MAX`
    // aborted the daemon (overflow checks on, `panic = "abort"`).
    #[test]
    fn test_parse_limit_clamps_every_site() {
        // `u64::MAX` on the JSON tool path can never reach an unchecked cast.
        assert_eq!(
            parse_limit(&json!({ "limit": u64::MAX }), None),
            Some(CATALOG_MAX_LIMIT)
        );
        assert_eq!(
            parse_limit(&json!({ "limit": u64::MAX }), Some(20)),
            Some(CATALOG_MAX_LIMIT)
        );
        // Ordinary values are untouched, an absent key keeps the default, and
        // an explicit 0 keeps its "no rows" meaning.
        assert_eq!(parse_limit(&json!({ "limit": 5 }), Some(20)), Some(5));
        assert_eq!(parse_limit(&json!({}), Some(20)), Some(20));
        assert_eq!(parse_limit(&json!({}), None), None);
        assert_eq!(parse_limit(&json!({ "limit": 0 }), Some(20)), Some(0));
    }

    // Regression (issue #633), end-to-end through `Tool::call`: the hybrid
    // branch is caller-selectable with `hybrid: true`, and it hands `limit`
    // straight to `CatalogSearchEngine::search`.
    #[tokio::test]
    async fn test_search_huge_limit_through_tool_path_is_bounded() {
        let engine = Arc::new(crate::engine::catalog::search::CatalogSearchEngine::new(
            &crate::config::CatalogSearchConfig::default(),
        ));
        let store = Arc::new(CatalogStore::new_in_memory().with_search_engine(engine));
        store
            .insert(IndexEntry {
                urn: "urn:kervan:artifact:test:audit".to_string(),
                category: IndexCategory::Artifact,
                name: "Audit Deliverable".to_string(),
                relative_path: PathBuf::from("docs/audit.html"),
                content_hash: "abcd".to_string(),
                size_bytes: 200,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                provenance: Provenance::default(),
                metadata: json!({}),
            })
            .await
            .unwrap();

        let tool = CatalogTool::new(store);
        let ctx = make_test_context();
        let prog = NoopProgress;

        for input in [
            json!({ "action": "search", "query": "audit", "hybrid": true, "limit": u64::MAX }),
            json!({ "action": "search", "query": "audit", "cross_project": true, "hybrid": true, "limit": u64::MAX }),
            json!({ "action": "history", "urn": "urn:kervan:artifact:test:audit", "limit": u64::MAX }),
        ] {
            let result = tool
                .call(input.clone(), &ctx, &prog)
                .await
                .unwrap_or_else(|e| panic!("input {input} errored: {e}"));
            assert!(!result.is_error, "input {input}");
            if let Some(items) = result.data.as_array() {
                assert!(
                    items.len() <= CATALOG_MAX_LIMIT,
                    "input {input} returned {} rows",
                    items.len()
                );
            }
        }
    }

    #[tokio::test]
    async fn test_catalog_tool_search_and_get() {
        let store = Arc::new(CatalogStore::new_in_memory());

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:test:audit".to_string(),
            category: IndexCategory::Artifact,
            name: "Audit Deliverable".to_string(),
            relative_path: PathBuf::from("docs/audit.html"),
            content_hash: "abcd".to_string(),
            size_bytes: 200,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        };
        store.insert(entry).await.unwrap();

        let tool = CatalogTool::new(store);
        let ctx = make_test_context();
        let prog = NoopProgress;

        // Verify read-only & concurrency flags for headless safety
        assert!(tool.is_read_only(&json!({})));
        assert!(tool.is_concurrency_safe(&json!({})));

        // Test search
        let search_res = tool
            .call(
                json!({
                    "action": "search",
                    "query": "audit"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!search_res.is_error);
        let search_str = search_res.data.to_string();
        assert!(search_str.contains("urn:kervan:artifact:test:audit"));

        // Test get by urn
        let get_res = tool
            .call(
                json!({
                    "action": "get",
                    "urn": "urn:kervan:artifact:test:audit"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!get_res.is_error);
        assert_eq!(
            get_res.data.get("name").and_then(|v| v.as_str()),
            Some("Audit Deliverable")
        );

        // Test get by path
        let get_path_res = tool
            .call(
                json!({
                    "action": "get",
                    "path": "docs/audit.html"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!get_path_res.is_error);
        assert_eq!(
            get_path_res.data.get("name").and_then(|v| v.as_str()),
            Some("Audit Deliverable")
        );

        // Test status / freshness action
        let status_res = tool
            .call(
                json!({
                    "action": "status",
                    "urn": "urn:kervan:artifact:test:audit"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!status_res.is_error);
        // File does not physically exist in ctx.cwd (/tmp), so it reports Missing
        assert_eq!(
            status_res.data.get("is_fresh").and_then(|v| v.as_bool()),
            Some(false)
        );
        let status_val = status_res.data.get("status").unwrap().to_string();
        assert!(status_val.contains("missing"));
    }

    #[tokio::test]
    async fn test_catalog_tool_status_fresh_by_path() {
        let temp = tempfile::tempdir().unwrap();
        let report_path = temp.path().join("docs").join("report.md");
        tokio::fs::create_dir_all(report_path.parent().unwrap())
            .await
            .unwrap();
        let content = b"# Fresh Audit Deliverable";
        tokio::fs::write(&report_path, content).await.unwrap();
        let content_hash = IndexEntry::compute_sha256(content);

        let store = Arc::new(CatalogStore::new_in_memory());
        let entry = IndexEntry {
            urn: "urn:kervan:artifact:test:report".to_string(),
            category: IndexCategory::Artifact,
            name: "Report".to_string(),
            relative_path: PathBuf::from("docs/report.md"),
            content_hash,
            size_bytes: content.len() as u64,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        };
        store.insert(entry).await.unwrap();

        let tool = CatalogTool::new(store);
        let mut ctx = make_test_context();
        ctx.cwd = temp.path().to_path_buf();
        let prog = NoopProgress;

        // Query by relative path with ./ prefix
        let res = tool
            .call(
                json!({
                    "action": "status",
                    "path": "./docs/report.md"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(
            res.data.get("is_fresh").and_then(|v| v.as_bool()),
            Some(true)
        );

        // Query by absolute path within workspace
        let abs_str = report_path.to_str().unwrap();
        let res_abs = tool
            .call(
                json!({
                    "action": "status",
                    "path": abs_str
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res_abs.is_error);
        assert_eq!(
            res_abs.data.get("is_fresh").and_then(|v| v.as_bool()),
            Some(true)
        );
    }

    #[tokio::test]
    async fn test_catalog_tool_history_and_why() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("catalog.jsonl");
        let store = Arc::new(CatalogStore::open(&db_path).await.unwrap());

        let spec_entry = IndexEntry {
            urn: "urn:kervan:artifact:test:spec".to_string(),
            category: IndexCategory::Artifact,
            name: "Spec".to_string(),
            relative_path: PathBuf::from("docs/spec.md"),
            content_hash: "hash_spec".to_string(),
            size_bytes: 50,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        };
        store.insert(spec_entry).await.unwrap();

        let target_entry = IndexEntry {
            urn: "urn:kervan:artifact:test:target".to_string(),
            category: IndexCategory::Artifact,
            name: "Target Deliverable".to_string(),
            relative_path: PathBuf::from("docs/target.md"),
            content_hash: "hash123".to_string(),
            size_bytes: 100,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({ "dependencies": ["urn:kervan:artifact:test:spec"] }),
        };
        store.insert(target_entry).await.unwrap();

        // Invalidate via upstream spec
        store
            .invalidate_recursive("urn:kervan:artifact:test:spec")
            .await;

        let tool = CatalogTool::new(store);
        let ctx = make_test_context();
        let prog = NoopProgress;

        // Verify read-only invariant for headless agent safety
        assert!(tool.is_read_only(&json!({ "action": "history" })));
        assert!(tool.is_read_only(&json!({ "action": "why" })));
        assert!(tool.is_concurrency_safe(&json!({ "action": "why" })));

        // Test action: history
        let res_hist = tool
            .call(
                json!({
                    "action": "history",
                    "urn": "urn:kervan:artifact:test:target"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res_hist.is_error);
        assert_eq!(
            res_hist.data.get("urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:test:target")
        );
        let count = res_hist.data.get("count").and_then(|v| v.as_u64()).unwrap();
        assert!(count >= 2);

        // Test action: why
        let res_why = tool
            .call(
                json!({
                    "action": "why",
                    "urn": "urn:kervan:artifact:test:target"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res_why.is_error);
        assert_eq!(
            res_why.data.get("is_stale").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            res_why.data.get("target_urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:test:target")
        );
    }

    /// Create a workspace with a file-backed catalog store holding one fresh
    /// artifact; the store is dropped so foreign read-only opens succeed.
    async fn seed_workspace(root: &Path, urn: &str, name: &str, rel: &str) {
        let cat_path = root.join(".kervan").join("catalog.jsonl");
        let store = CatalogStore::open(&cat_path).await.unwrap();

        let file = root.join(rel);
        tokio::fs::create_dir_all(file.parent().unwrap())
            .await
            .unwrap();
        let content = format!("# {name}");
        tokio::fs::write(&file, content.as_bytes()).await.unwrap();

        let entry = IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: name.to_string(),
            relative_path: std::path::PathBuf::from(rel),
            content_hash: IndexEntry::compute_sha256(content.as_bytes()),
            size_bytes: content.len() as u64,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        };
        store.insert(entry).await.unwrap();
    }

    async fn cross_project_fixture(
        temp: &Path,
    ) -> (
        Arc<CatalogStore>,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        use crate::engine::catalog::FederatedCatalog;

        let local_root = temp.join("local-ws");
        let alpha = temp.join("alpha");
        let beta = temp.join("beta");

        seed_workspace(
            &local_root,
            "urn:kervan:artifact:local-ws:report",
            "local-report",
            "docs/local.md",
        )
        .await;
        seed_workspace(
            &alpha,
            "urn:kervan:artifact:alpha:doc",
            "alpha-doc",
            "docs/a.md",
        )
        .await;
        seed_workspace(
            &beta,
            "urn:kervan:artifact:beta:doc",
            "beta-doc",
            "docs/b.md",
        )
        .await;

        let local_store = Arc::new(
            CatalogStore::open(&local_root.join(".kervan").join("catalog.jsonl"))
                .await
                .unwrap(),
        );

        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new_with_path(
            temp.join("projects.json"),
        ));
        for cwd in [&local_root, &alpha, &beta] {
            reg.register(cwd.to_string_lossy().to_string(), "fixture".to_string())
                .await
                .unwrap();
        }

        let fed = FederatedCatalog::new(reg).with_local_store("local-ws", (*local_store).clone());
        local_store.set_federation(Arc::new(fed)).await;

        (local_store, local_root, alpha, beta)
    }

    #[tokio::test]
    async fn test_catalog_tool_cross_project_list_search_and_status() {
        let temp = tempfile::tempdir().unwrap();
        let (local_store, local_root, _alpha, _beta) = cross_project_fixture(temp.path()).await;

        let tool = CatalogTool::new(local_store);
        let mut ctx = make_test_context();
        ctx.cwd = local_root.clone();
        let prog = NoopProgress;

        // cross_project list merges every project's store, labeled per project
        let res = tool
            .call(
                json!({"action": "list", "cross_project": true}),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        let arr = res.data.as_array().unwrap();
        assert_eq!(arr.len(), 3, "one entry per seeded workspace");
        assert!(arr.iter().all(|e| e.get("project").is_some()));

        // cross_project keyword search filters across stores
        let res = tool
            .call(
                json!({"action": "search", "query": "beta-doc", "cross_project": true}),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        let arr = res.data.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].get("project").and_then(|v| v.as_str()), Some("beta"));
        assert_eq!(
            arr[0].get("urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:beta:doc")
        );

        // cross_project freshness by path evaluates against the owning root
        let res = tool
            .call(
                json!({"action": "status", "path": "docs/b.md", "cross_project": true}),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(
            res.data.get("is_fresh").and_then(|v| v.as_bool()),
            Some(true)
        );

        // project-scoped list routes to exactly one store
        let res = tool
            .call(json!({"action": "list", "project": "alpha"}), &ctx, &prog)
            .await
            .unwrap();
        assert!(!res.is_error);
        let arr = res.data.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(
            arr[0].get("urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:alpha:doc")
        );

        // Unknown project slugs fail with an actionable error
        let res = tool
            .call(json!({"action": "list", "project": "nope"}), &ctx, &prog)
            .await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn test_catalog_tool_cross_project_get_by_path_labels_project() {
        let temp = tempfile::tempdir().unwrap();
        let (local_store, local_root, _alpha, beta) = cross_project_fixture(temp.path()).await;

        let tool = CatalogTool::new(local_store);
        let mut ctx = make_test_context();
        ctx.cwd = local_root.clone();
        let prog = NoopProgress;

        let res = tool
            .call(
                json!({"action": "get", "path": "docs/b.md", "cross_project": true}),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        assert_eq!(
            res.data.get("project").and_then(|v| v.as_str()),
            Some("beta")
        );
        assert_eq!(
            res.data.get("urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:beta:doc")
        );
        assert_eq!(beta.file_name().and_then(|n| n.to_str()), Some("beta"));
    }

    /// Build a CAS-style entry the way the Phase-1 (#209) registration path
    /// stamps it: the sha marker + origin ride `metadata`, agent/team ride
    /// `provenance` (mirrors cas_return / cas_publish registration).
    fn cas_sha_entry(urn: &str, name: &str, rel: &str, sha: &str, agent: &str) -> IndexEntry {
        IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: name.to_string(),
            relative_path: PathBuf::from(rel),
            content_hash: sha.to_string(),
            size_bytes: 64,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance {
                project_slug: "proj".to_string(),
                agent_id: Some(agent.to_string()),
                team_id: Some("team-1".to_string()),
                ..Default::default()
            },
            metadata: json!({
                "content_sha256": sha,
                "origin_node": "urn:kervan:node:peer-9",
                "perspective": "landing",
            }),
        }
    }

    /// #223 acceptance 1: a CAS deliverable registered through the Phase-1
    /// fixture is resolvable at the TOOL level by `content_sha256`, returning
    /// the full identity: urn, path, origin node, agent, perspective.
    #[tokio::test]
    async fn catalogtool_content_sha256_query_returns_registered_entry() {
        let temp = tempfile::tempdir().unwrap();
        let catalog_path = temp.path().join("catalog.jsonl");
        let sha = IndexEntry::compute_sha256(b"content-addressed bytes");

        let store = Arc::new(CatalogStore::open(&catalog_path).await.unwrap());
        store
            .insert(cas_sha_entry(
                "urn:kervan:artifact:proj:sha-1",
                "Pinned Report",
                "out/pinned.md",
                &sha,
                "agent-7",
            ))
            .await
            .unwrap();
        store
            .insert(cas_sha_entry(
                "urn:kervan:artifact:proj:plain",
                "Plain Report",
                "out/plain.md",
                &IndexEntry::compute_sha256(b"mutable bytes"),
                "agent-8",
            ))
            .await
            .unwrap();

        let tool = CatalogTool::new(store);
        let ctx = make_test_context();
        let prog = NoopProgress;

        let res = tool
            .call(
                json!({ "action": "search", "content_sha256": sha }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        let arr = res.data.as_array().expect("search returns an entry array");
        assert_eq!(arr.len(), 1, "exactly the sha-pinned entry matches");
        let hit = &arr[0];
        assert_eq!(
            hit.get("urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:proj:sha-1")
        );
        assert_eq!(
            hit.get("relative_path").and_then(|v| v.as_str()),
            Some("out/pinned.md")
        );
        assert_eq!(
            hit.pointer("/metadata/origin_node")
                .and_then(|v| v.as_str()),
            Some("urn:kervan:node:peer-9")
        );
        assert_eq!(
            hit.pointer("/metadata/perspective")
                .and_then(|v| v.as_str()),
            Some("landing")
        );
        assert_eq!(
            hit.pointer("/provenance/agent_id").and_then(|v| v.as_str()),
            Some("agent-7")
        );
    }

    /// #223 acceptance 2 (negative pin): with the parameter ABSENT the query
    /// keeps today's semantics — no sha filtering is applied, keyword results
    /// come back exactly as before.
    #[tokio::test]
    async fn catalogtool_without_sha_unchanged_results() {
        let store = Arc::new(CatalogStore::new_in_memory());
        let sha = IndexEntry::compute_sha256(b"content-addressed bytes");
        store
            .insert(cas_sha_entry(
                "urn:kervan:artifact:proj:sha-1",
                "Pinned Report",
                "out/pinned.md",
                &sha,
                "agent-7",
            ))
            .await
            .unwrap();
        store
            .insert(cas_sha_entry(
                "urn:kervan:artifact:proj:plain",
                "Plain Report",
                "out/plain.md",
                &IndexEntry::compute_sha256(b"mutable bytes"),
                "agent-8",
            ))
            .await
            .unwrap();

        let tool = CatalogTool::new(store);
        let ctx = make_test_context();
        let prog = NoopProgress;

        let res = tool
            .call(
                json!({ "action": "search", "query": "Report" }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        let arr = res.data.as_array().unwrap();
        assert_eq!(
            arr.len(),
            2,
            "without content_sha256 both entries match — no implicit sha filter"
        );

        // With the parameter present the filter applies (contrast pin).
        let res = tool
            .call(
                json!({ "action": "search", "query": "Report", "content_sha256": sha }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        let arr = res.data.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(
            arr[0].get("urn").and_then(|v| v.as_str()),
            Some("urn:kervan:artifact:proj:sha-1")
        );
    }

    /// #223 acceptance 3 (mirrors the #220 `schema_exposes_deliverables_contract`
    /// pin): the CatalogTool schema must EXPOSE `content_sha256` — required to
    /// appear with its exact-match semantics, and required to stay OPTIONAL
    /// (absent = current behavior).
    #[tokio::test]
    async fn catalogtool_schema_exposes_content_sha256_query() {
        let schema = CatalogTool::new(Arc::new(CatalogStore::new_in_memory())).input_schema();
        let props = schema.properties.expect("schema must declare properties");
        let sha_prop = props
            .get("content_sha256")
            .expect("CatalogTool schema must expose 'content_sha256'");
        assert_eq!(
            sha_prop["type"], "string",
            "the sha filter is a hex digest string"
        );
        let desc = sha_prop["description"].as_str().unwrap_or_default();
        assert!(
            desc.contains("EXACT-MATCH"),
            "the identity-lookup semantics must stay documented: {desc}"
        );
        assert!(
            desc.contains("CAS deliverables manifest"),
            "the acquisition path (CAS manifest) must stay documented: {desc}"
        );
        // Locked the other way: the field is additive and optional — making
        // it required would break every existing caller.
        let required = schema.required.as_deref().unwrap_or(&[]);
        assert!(
            !required.iter().any(|r| r == "content_sha256"),
            "content_sha256 must stay optional"
        );
    }

    /// #223 acceptance 4: the tool-layer contract is the library's — an
    /// exact match on the full digest. A one-byte-different sha and a bare
    /// prefix both return nothing; fuzzy/prefix behavior is never invented.
    #[tokio::test]
    async fn catalogtool_sha_query_is_exact_match_no_fuzzy() {
        let store = Arc::new(CatalogStore::new_in_memory());
        let sha = IndexEntry::compute_sha256(b"content-addressed bytes");
        store
            .insert(cas_sha_entry(
                "urn:kervan:artifact:proj:sha-1",
                "Pinned Report",
                "out/pinned.md",
                &sha,
                "agent-7",
            ))
            .await
            .unwrap();

        let tool = CatalogTool::new(store);
        let ctx = make_test_context();
        let prog = NoopProgress;

        // Flip exactly one hex digit of the true digest.
        let wrong_sha: String = sha
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i == 0 {
                    if c == '0' {
                        '1'
                    } else {
                        '0'
                    }
                } else {
                    c
                }
            })
            .collect();
        assert_ne!(wrong_sha, sha);

        for bad in [wrong_sha, sha[..63].to_string()] {
            let res = tool
                .call(
                    json!({ "action": "search", "content_sha256": bad }),
                    &ctx,
                    &prog,
                )
                .await
                .unwrap();
            assert!(!res.is_error);
            let arr = res.data.as_array().unwrap();
            assert!(
                arr.is_empty(),
                "sha {bad:?} must not match — no fuzzy or prefix behavior"
            );
        }
    }
}
