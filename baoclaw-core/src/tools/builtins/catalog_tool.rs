use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

use crate::engine::catalog::{CatalogQuery, CatalogStore, IndexCategory};
use crate::tools::trait_def::*;

/// Built-in tool for querying and discovering registered catalog items
/// (artifacts, skills, prompts, plugins, memory) across projects.
pub struct CatalogTool {
    catalog: Arc<CatalogStore>,
}

impl CatalogTool {
    pub fn new(catalog: Arc<CatalogStore>) -> Self {
        Self { catalog }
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
                    "description": "Optional target project slug for cross-project queries"
                },
                "cross_project": {
                    "type": "boolean",
                    "description": "When true, enables searching or resolving across all fleet workspaces"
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
                    "description": "Maximum number of results to return (default 20)"
                }
            })),
            required: None,
            description: Some(
                "Search and discover artifacts, skills, prompts, plugins, and memory in the BaoClaw catalog"
                    .to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        "Search and discover artifacts, skills, prompts, plugins, and memory in the BaoClaw catalog across local and fleet workspaces. \
         Use action 'search' to find items by keyword, 'get' to inspect an entry by URN or relative path, \
         'list' to view all registered items within a category, 'status' / 'freshness' to check real-time \
         freshness and staleness, 'history' to review historical lifecycle events, 'why' to analyze \
         the causal invalidation chain and root cause of stale deliverables, or 'fleet' to inspect \
         deliverable health across all registered fleet workspaces. Specify 'cross_project: true' or 'project: <slug>' for multi-workspace queries."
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

        match action {
            "get" => {
                let urn = input.get("urn").and_then(|v| v.as_str());
                let path = input.get("path").and_then(|v| v.as_str());

                let entry = if let Some(urn_str) = urn {
                    self.catalog.get(urn_str).await
                } else if let Some(p) = path {
                    let path_obj = Path::new(p);
                    let p1 = path_obj.strip_prefix(&_context.cwd).unwrap_or(path_obj);
                    let clean_p = p1.strip_prefix("./").unwrap_or(p1);
                    match self.catalog.find_by_path(clean_p).await {
                        Some(e) => Some(e),
                        None => self.catalog.find_by_path(path_obj).await,
                    }
                } else {
                    return Err(ToolError::ExecutionFailed(
                        "Action 'get' requires either 'urn' or 'path' argument".to_string(),
                    ));
                };

                match entry {
                    Some(item) => Ok(ToolResult {
                        data: serde_json::to_value(&item).unwrap_or_default(),
                        is_error: false,
                    }),
                    None => Err(ToolError::ExecutionFailed(format!(
                        "Catalog item not found (urn: {:?}, path: {:?})",
                        urn, path
                    ))),
                }
            }
            "list" => {
                let cat_str = input.get("category").and_then(|v| v.as_str());
                let entries = if let Some(cs) = cat_str {
                    match cs.parse::<IndexCategory>() {
                        Ok(cat) => self.catalog.list_category(cat).await,
                        Err(e) => return Err(ToolError::ExecutionFailed(e.to_string())),
                    }
                } else {
                    self.catalog.list_all().await
                };

                Ok(ToolResult {
                    data: serde_json::to_value(&entries).unwrap_or_default(),
                    is_error: false,
                })
            }
            "status" | "freshness" => {
                let urn = input.get("urn").and_then(|v| v.as_str());
                let path = input.get("path").and_then(|v| v.as_str());

                let status = if let Some(urn_str) = urn {
                    self.catalog
                        .check_freshness(urn_str, &_context.cwd, None)
                        .await
                } else if let Some(p) = path {
                    let path_obj = Path::new(p);
                    let p1 = path_obj.strip_prefix(&_context.cwd).unwrap_or(path_obj);
                    let clean_p = p1.strip_prefix("./").unwrap_or(p1);
                    match self
                        .catalog
                        .find_freshness_by_path(clean_p, &_context.cwd, None)
                        .await
                    {
                        Some(s) => Some(s),
                        None => {
                            self.catalog
                                .find_freshness_by_path(path_obj, &_context.cwd, None)
                                .await
                        }
                    }
                } else {
                    return Err(ToolError::ExecutionFailed(
                        "Action 'status' requires either 'urn' or 'path' argument".to_string(),
                    ));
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
                        "Catalog item not found (urn: {:?}, path: {:?})",
                        urn, path
                    ))),
                }
            }
            "history" => {
                let urn = input.get("urn").and_then(|v| v.as_str());
                let path = input.get("path").and_then(|v| v.as_str());
                let at = input.get("at").and_then(|v| v.as_str());
                let limit = input
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(20);

                let target_urn = if let Some(urn_str) = urn {
                    urn_str.to_string()
                } else if let Some(p) = path {
                    let path_obj = Path::new(p);
                    let p1 = path_obj.strip_prefix(&_context.cwd).unwrap_or(path_obj);
                    let clean_p = p1.strip_prefix("./").unwrap_or(p1);
                    let entry = match self.catalog.find_by_path(clean_p).await {
                        Some(e) => Some(e),
                        None => self.catalog.find_by_path(path_obj).await,
                    };
                    match entry {
                        Some(e) => e.urn,
                        None => {
                            return Err(ToolError::ExecutionFailed(format!(
                                "Catalog item not found for path: {p}"
                            )));
                        }
                    }
                } else {
                    return Err(ToolError::ExecutionFailed(
                        "Action 'history' requires either 'urn' or 'path' argument".to_string(),
                    ));
                };

                let max_seq = match at {
                    Some(spec) => {
                        let replay = self.catalog.state_at(spec).map_err(|e| {
                            ToolError::ExecutionFailed(format!(
                                "Invalid time-travel specifier '{spec}': {e}"
                            ))
                        })?;
                        Some(replay.info.effective_seq)
                    }
                    None => None,
                };

                match self.catalog.history(&target_urn, max_seq) {
                    Ok(mut records) => {
                        if limit > 0 && records.len() > limit {
                            records.truncate(limit);
                        }
                        let count = records.len();
                        Ok(ToolResult {
                            data: json!({
                                "urn": target_urn,
                                "count": count,
                                "events": records,
                            }),
                            is_error: false,
                        })
                    }
                    Err(e) => Err(ToolError::ExecutionFailed(e.to_string())),
                }
            }
            "why" => {
                let urn = input.get("urn").and_then(|v| v.as_str());
                let path = input.get("path").and_then(|v| v.as_str());
                let at = input.get("at").and_then(|v| v.as_str());

                let target_urn = if let Some(urn_str) = urn {
                    urn_str.to_string()
                } else if let Some(p) = path {
                    let path_obj = Path::new(p);
                    let p1 = path_obj.strip_prefix(&_context.cwd).unwrap_or(path_obj);
                    let clean_p = p1.strip_prefix("./").unwrap_or(p1);
                    let entry = match self.catalog.find_by_path(clean_p).await {
                        Some(e) => Some(e),
                        None => self.catalog.find_by_path(path_obj).await,
                    };
                    match entry {
                        Some(e) => e.urn,
                        None => {
                            return Err(ToolError::ExecutionFailed(format!(
                                "Catalog item not found for path: {p}"
                            )));
                        }
                    }
                } else {
                    return Err(ToolError::ExecutionFailed(
                        "Action 'why' requires either 'urn' or 'path' argument".to_string(),
                    ));
                };

                match self.catalog.why(&target_urn, at).await {
                    Ok(explanation) => Ok(ToolResult {
                        data: serde_json::to_value(&explanation).unwrap_or_default(),
                        is_error: false,
                    }),
                    Err(e) => Err(ToolError::ExecutionFailed(e.to_string())),
                }
            }
            "fleet" => {
                let fed = match self.catalog.federation().await {
                    Some(f) => f,
                    None => {
                        let reg = Arc::new(crate::engine::projects::ProjectRegistry::new());
                        let local_slug = _context
                            .cwd
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("current");
                        Arc::new(
                            crate::engine::catalog::FederatedCatalog::new(reg)
                                .with_local_store(local_slug, (*self.catalog).clone()),
                        )
                    }
                };
                let report = fed.fleet_status().await.map_err(|e| {
                    ToolError::ExecutionFailed(format!("Failed to retrieve fleet status: {}", e))
                })?;
                Ok(ToolResult {
                    data: json!({
                        "summary": report.render_text(),
                        "report": report
                    }),
                    is_error: false,
                })
            }
            _ => {
                let query_kw = input
                    .get("query")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let cat = input
                    .get("category")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<IndexCategory>().ok());
                let limit = input
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .or(Some(20));

                let query = CatalogQuery {
                    category: cat,
                    keyword: query_kw,
                    limit,
                    ..Default::default()
                };

                let results = self.catalog.query(&query).await;
                Ok(ToolResult {
                    data: serde_json::to_value(&results).unwrap_or_default(),
                    is_error: false,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::{IndexCategory, IndexEntry, Provenance};
    use chrono::Utc;
    use std::path::PathBuf;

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
        }
    }

    #[tokio::test]
    async fn test_catalog_tool_search_and_get() {
        let store = Arc::new(CatalogStore::new_in_memory());

        let entry = IndexEntry {
            urn: "urn:baoclaw:artifact:test:audit".to_string(),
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
        assert!(search_str.contains("urn:baoclaw:artifact:test:audit"));

        // Test get by urn
        let get_res = tool
            .call(
                json!({
                    "action": "get",
                    "urn": "urn:baoclaw:artifact:test:audit"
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
                    "urn": "urn:baoclaw:artifact:test:audit"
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
            urn: "urn:baoclaw:artifact:test:report".to_string(),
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
            urn: "urn:baoclaw:artifact:test:spec".to_string(),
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
            urn: "urn:baoclaw:artifact:test:target".to_string(),
            category: IndexCategory::Artifact,
            name: "Target Deliverable".to_string(),
            relative_path: PathBuf::from("docs/target.md"),
            content_hash: "hash123".to_string(),
            size_bytes: 100,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({ "dependencies": ["urn:baoclaw:artifact:test:spec"] }),
        };
        store.insert(target_entry).await.unwrap();

        // Invalidate via upstream spec
        store
            .invalidate_recursive("urn:baoclaw:artifact:test:spec")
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
                    "urn": "urn:baoclaw:artifact:test:target"
                }),
                &ctx,
                &prog,
            )
            .await
            .unwrap();
        assert!(!res_hist.is_error);
        assert_eq!(
            res_hist.data.get("urn").and_then(|v| v.as_str()),
            Some("urn:baoclaw:artifact:test:target")
        );
        let count = res_hist.data.get("count").and_then(|v| v.as_u64()).unwrap();
        assert!(count >= 2);

        // Test action: why
        let res_why = tool
            .call(
                json!({
                    "action": "why",
                    "urn": "urn:baoclaw:artifact:test:target"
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
            Some("urn:baoclaw:artifact:test:target")
        );
    }
}
