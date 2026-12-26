use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

use crate::engine::memory::{MemoryStore, MemoryStoreRegistry};
use crate::tools::trait_def::*;

pub use crate::engine::memory::search::{entry_score, query_terms, IMPORTANCE_WEIGHT};

const DEFAULT_LIMIT: usize = 5;

pub struct MemorySearchTool {
    store: Arc<MemoryStore>,
    /// When set, recalls read the store scoped to the calling session's cwd
    /// (#571) instead of the daemon-wide store the tool was built with.
    registry: Option<Arc<MemoryStoreRegistry>>,
}

impl MemorySearchTool {
    pub fn new(store: Arc<MemoryStore>) -> Self {
        Self {
            store,
            registry: None,
        }
    }

    /// Resolve the store from the live per-project registry, keyed by the
    /// calling session's cwd. Without a registry the fixed store is used.
    pub fn with_store_registry(mut self, registry: Arc<MemoryStoreRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    fn store_for(&self, cwd: &Path) -> Arc<MemoryStore> {
        match &self.registry {
            Some(registry) if !cwd.as_os_str().is_empty() => registry.store_for(cwd),
            _ => Arc::clone(&self.store),
        }
    }
}

#[async_trait]
impl Tool for MemorySearchTool {
    fn name(&self) -> &str {
        "MemorySearch"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["SearchMemory", "RecallMemory"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "query": { "type": "string", "description": "Keywords to look for (names, paths, tools, error codes — matching is keyword-based, not semantic)" },
                "limit": { "type": "integer", "description": "Maximum results to return (1-20, default 5)" },
                "category": {
                    "type": "string",
                    "enum": ["fact", "preference", "decision", "experience"],
                    "description": "Optional category filter: 'fact', 'preference', 'decision', or 'experience'. If omitted, searches across all categories."
                }
            })),
            required: Some(vec!["query".to_string()]),
            description: Some(
                "Search long-term memory for previously saved facts, preferences, decisions and experiences (read-only: searching never changes memory)"
                    .to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        "Search long-term memory (facts, preferences, decisions and distilled experiences saved across sessions). \
         Use it when the prompt's long-term memory section does not cover what you need, and \
         before asking the user for context you may already have been told. Matching is \
         keyword-based: query with distinctive words, identifiers or error codes rather than \
         full sentences. This is a pure read: searching never boosts, archives or otherwise \
         changes stored memories, so parallel searches are order-independent. Use MemoryTool \
         to save or update a memory."
            .to_string()
    }

    // A pure lookup over the user's own memory store — same permission class
    // as Grep/Glob: no prompt, and callable from headless engines (#1194).
    // Recall bookkeeping lives in explicit MemoryTool writes, never here.
    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let store = self.store_for(&context.cwd);
        let query = input
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'query'".into()))?;
        let limit = input
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| (v as usize).clamp(1, 20))
            .unwrap_or(DEFAULT_LIMIT);
        let target_category = input
            .get("category")
            .and_then(|v| v.as_str())
            .map(crate::engine::memory::parse_category);

        let terms = query_terms(query);
        if terms.is_empty() {
            return Ok(ToolResult {
                data: json!({
                    "results": [],
                    "count": 0,
                    "linked": [],
                    "query": query,
                    "note": "Empty query. Pass the keywords to look for."
                }),
                is_error: false,
            });
        }

        let scored = store
            .search_scored_with_links(query, target_category, false, limit)
            .await;

        let results: Vec<Value> = scored
            .entries
            .iter()
            .map(|(_, e)| {
                json!({
                    "id": e.id,
                    "content": e.content,
                    "category": e.category.to_string(),
                    "source": e.source,
                    "importance": e.importance,
                    "recall_count": e.recall_count,
                    "created_at": e.created_at,
                })
            })
            .collect();

        let mut data = json!({
            "results": results,
            "count": results.len(),
            "linked": scored.linked,
            "query": query
        });
        if results.is_empty() {
            data["note"] = json!(
                "No memories matched. Retry with fewer or rarer keywords, or exact literals \
                 (paths, identifiers, error codes). Nothing in memory is not the same as the \
                 user never having told you — long-term memory only holds what was saved."
            );
        }
        Ok(ToolResult {
            data,
            is_error: false,
        })
    }
}

#[cfg(test)]
#[path = "memory_search_tool_tests.rs"]
mod tests;
