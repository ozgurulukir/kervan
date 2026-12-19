//! Cross-project (federated) arm of `CatalogTool`.
//!
//! Owns fleet-wide resolution and project-labeled result shaping. The local,
//! single-store arm lives in the parent module; both share the query/selector
//! helpers declared there.

use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

use super::{
    build_catalog_query, clean_relative_path, history_payload, list_limit, parse_limit,
    sha_pinned_input, CatalogSelector,
};
use crate::engine::catalog::federation::{slug_for_cwd, FederatedCatalog};
use crate::engine::catalog::{CatalogStore, IndexEntry};
use crate::tools::trait_def::{ToolError, ToolResult};
/// Serialize an entry with the serving project's slug attached, so
/// cross-project result lists identify where each entry came from.
pub(super) fn tagged_entry_json(project: &str, entry: &IndexEntry) -> Value {
    let mut v = serde_json::to_value(entry).unwrap_or_default();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("project".to_string(), json!(project));
    }
    v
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
pub(super) async fn run_cross_project_action(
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
