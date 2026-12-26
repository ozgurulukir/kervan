use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::tools::trait_def::*;

/// TODO list management tool — stores items in .kervan/todo.json
pub struct TodoWriteTool;

impl Default for TodoWriteTool {
    fn default() -> Self {
        Self::new()
    }
}

impl TodoWriteTool {
    pub fn new() -> Self {
        Self
    }

    /// Count open (not completed) items in `<cwd>/.kervan/todo.json`, the
    /// store this tool writes (#1059), but only when the store was written
    /// at or after `since` (#1061): a todo file untouched since before the
    /// current query started holds an earlier query's leftovers, not this
    /// query's pending work, so it reports `Some(0)` instead of counting
    /// stale items into the promise guard's mid-task trigger. A store the
    /// current query engages with (creating or updating items) has a fresh
    /// mtime and counts normally. `None` when no file exists — the caller
    /// reads that as "no pending-work source on this surface". A corrupt
    /// file also reads as `None` here (fail-closed: the promise guard's
    /// mid-task path stays off), but is logged so the two cases stay
    /// distinguishable in logs — `TodoWriteTool::call` itself hard-errors
    /// on the same corruption.
    pub async fn open_todo_count_written_since(
        cwd: &std::path::Path,
        since: std::time::SystemTime,
    ) -> Option<u32> {
        let path = cwd.join(".kervan").join("todo.json");
        match tokio::fs::metadata(&path).await {
            Ok(meta) => {
                if let Ok(mtime) = meta.modified() {
                    if mtime < since {
                        return Some(0);
                    }
                }
            }
            Err(_) => return None,
        }
        let content = tokio::fs::read_to_string(&path).await.ok()?;
        let items: Vec<TodoItem> = match serde_json::from_str(&content) {
            Ok(items) => items,
            Err(e) => {
                tracing::warn!(
                    "open_todo_count_written_since: todo.json is unreadable ({e}); \
                     promise-guard pending-work signal unavailable"
                );
                return None;
            }
        };
        Some(items.iter().filter(|i| !i.completed).count() as u32)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct TodoItem {
    text: String,
    completed: bool,
    priority: String,
    created_at: String,
}

#[async_trait]
impl Tool for TodoWriteTool {
    fn name(&self) -> &str {
        "TodoWriteTool"
    }

    fn permission_field(&self) -> Option<&str> {
        Some("operation")
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Todo"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["add", "complete", "remove", "list", "archive"]
                },
                "text": { "type": "string", "description": "TODO content (for add)" },
                "index": { "type": "integer", "description": "TODO index (for complete/remove)" },
                "priority": { "type": "string", "enum": ["high", "medium", "low"] },
                "status": {
                    "type": "string",
                    "enum": ["open", "done", "all"],
                    "description": "Filter by status for list (open, done, or all)"
                },
                "since": { "type": "string", "description": "RFC 3339 or YYYY-MM-DD date filter" },
                "limit": { "type": "integer", "description": "Maximum number of items to return" },
                "offset": { "type": "integer", "description": "Pagination offset" }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some("Manage project TODO list".to_string()),
        }
    }

    fn prompt(&self) -> String {
        "Manage a project TODO list. Supports add, complete, remove, list (with status/since/limit/offset filters), and archive operations. \
         The list is the durable queue state across fresh sessions and wake-ups (issue #, branch, PR #, verdict, round) — chat memory does not survive a new session, so record state here, not in prose. \
         list defaults: offset 0 and no limit (all matching items) — page with limit+offset on long lists. \
         If todo.json is corrupted, every operation refuses with the parse error instead of wiping the list; repair or remove the file to recover."
            .to_string()
    }

    fn is_read_only(&self, input: &Value) -> bool {
        input.get("operation").and_then(|v| v.as_str()) == Some("list")
    }

    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.is_read_only(input)
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let operation = input
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'operation'".to_string()))?;

        let todo_dir = context.cwd.join(".kervan");
        let todo_path = todo_dir.join("todo.json");

        // Load existing items
        let mut items: Vec<TodoItem> = if todo_path.exists() {
            let content = tokio::fs::read_to_string(&todo_path).await.map_err(|e| {
                ToolError::ExecutionFailed(format!("Failed to read todo.json: {}", e))
            })?;
            // Refuse to proceed on a corrupt file so existing items are not
            // silently wiped by the next write.
            serde_json::from_str(&content).map_err(|e| {
                ToolError::ExecutionFailed(format!(
                    "todo.json is corrupted ({}). Repair or remove {} before using the todo tool.",
                    e,
                    todo_path.display()
                ))
            })?
        } else {
            Vec::new()
        };

        let result = match operation {
            "add" => {
                let text = input.get("text").and_then(|v| v.as_str()).ok_or_else(|| {
                    ToolError::ExecutionFailed("Missing 'text' for add operation".to_string())
                })?;
                let priority = input
                    .get("priority")
                    .and_then(|v| v.as_str())
                    .unwrap_or("medium")
                    .to_string();
                let item = TodoItem {
                    text: text.to_string(),
                    completed: false,
                    priority,
                    created_at: chrono::Utc::now().to_rfc3339(),
                };
                items.push(item.clone());
                json!({ "added": item, "total": items.len() })
            }
            "complete" => {
                let index = input
                    .get("index")
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                    })
                    .map(|v| v as usize)
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'index' for complete operation".to_string(),
                        )
                    })?;
                if index >= items.len() {
                    return Err(ToolError::ExecutionFailed(format!(
                        "index {} out of range (0..{})",
                        index,
                        items.len()
                    )));
                }
                items[index].completed = true;
                json!({ "completed": items[index], "total": items.len() })
            }
            "remove" => {
                let index = input
                    .get("index")
                    .and_then(|v| {
                        v.as_u64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                    })
                    .map(|v| v as usize)
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'index' for remove operation".to_string(),
                        )
                    })?;
                if index >= items.len() {
                    return Err(ToolError::ExecutionFailed(format!(
                        "index {} out of range (0..{})",
                        index,
                        items.len()
                    )));
                }
                let removed = items.remove(index);
                json!({ "removed": removed, "total": items.len() })
            }
            "list" => {
                let status_filter = input
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("all");
                let since_filter = input.get("since").and_then(|v| v.as_str());
                let parsed_since = since_filter.and_then(|s| {
                    chrono::DateTime::parse_from_rfc3339(s)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .ok()
                        .or_else(|| {
                            chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                                .ok()
                                .and_then(|d| d.and_hms_opt(0, 0, 0))
                                .map(|dt| {
                                    chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(
                                        dt,
                                        chrono::Utc,
                                    )
                                })
                        })
                });

                let now = chrono::Utc::now();
                let mut matching: Vec<Value> = Vec::new();

                for (idx, item) in items.iter().enumerate() {
                    let matches_status = match status_filter {
                        "open" => !item.completed,
                        "done" => item.completed,
                        _ => true,
                    };
                    if !matches_status {
                        continue;
                    }

                    if let Some(since_dt) = parsed_since {
                        if let Ok(item_dt) = chrono::DateTime::parse_from_rfc3339(&item.created_at)
                        {
                            if item_dt.with_timezone(&chrono::Utc) < since_dt {
                                continue;
                            }
                        }
                    }

                    let mut val = serde_json::to_value(item).map_err(|e| {
                        ToolError::ExecutionFailed(format!("Failed to serialize item: {}", e))
                    })?;
                    val["index"] = json!(idx);
                    if let Ok(created) = chrono::DateTime::parse_from_rfc3339(&item.created_at) {
                        let age = (now - created.with_timezone(&chrono::Utc)).num_days();
                        val["age_days"] = json!(age.max(0));
                    }
                    matching.push(val);
                }

                let total_all = items.len();
                let total_matching = matching.len();
                let offset = input.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let limit = input
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize);

                let paged_items = if offset >= matching.len() {
                    Vec::new()
                } else {
                    let end = match limit {
                        Some(l) => std::cmp::min(offset.saturating_add(l), matching.len()),
                        None => matching.len(),
                    };
                    matching[offset..end].to_vec()
                };

                let mut out = json!({
                    "items": paged_items,
                    "total": total_matching,
                    "total_all": total_all,
                });
                if offset > 0 {
                    out["offset"] = json!(offset);
                }
                if let Some(l) = limit {
                    out["limit"] = json!(l);
                }
                out
            }
            "archive" => {
                let (mut to_archive, remaining): (Vec<TodoItem>, Vec<TodoItem>) =
                    items.into_iter().partition(|it| it.completed);
                items = remaining;

                if to_archive.is_empty() {
                    json!({
                        "archived": 0,
                        "remaining": items.len(),
                        "path": Value::Null,
                    })
                } else {
                    tokio::fs::create_dir_all(&todo_dir).await.map_err(|e| {
                        ToolError::ExecutionFailed(format!("Failed to create .kervan dir: {}", e))
                    })?;

                    let date_str = chrono::Utc::now().format("%Y%m%d").to_string();
                    let archive_filename = format!("todo-archive-{}.json", date_str);
                    let archive_path = todo_dir.join(&archive_filename);

                    let mut existing_archive: Vec<TodoItem> = if archive_path.exists() {
                        let content =
                            tokio::fs::read_to_string(&archive_path)
                                .await
                                .map_err(|e| {
                                    ToolError::ExecutionFailed(format!(
                                        "Failed to read archive: {}",
                                        e
                                    ))
                                })?;
                        // Refuse a corrupt archive for the same reason as
                        // todo.json: defaulting to an empty vec would wipe
                        // every previously archived item on the next write.
                        serde_json::from_str(&content).map_err(|e| {
                            ToolError::ExecutionFailed(format!(
                                "{} is corrupted ({}). Repair or remove it before archiving again.",
                                archive_path.display(),
                                e
                            ))
                        })?
                    } else {
                        Vec::new()
                    };

                    // Idempotent append: skip items already archived. A prior
                    // run may have committed the archive but failed to commit
                    // todo.json; without this guard the next archive would
                    // duplicate those completed items.
                    to_archive.retain(|item| !existing_archive.contains(item));
                    let archived_count = to_archive.len();
                    existing_archive.extend(to_archive);

                    let serialized =
                        serde_json::to_string_pretty(&existing_archive).map_err(|e| {
                            ToolError::ExecutionFailed(format!(
                                "Failed to serialize archive: {}",
                                e
                            ))
                        })?;
                    crate::fs_atomic::write_atomic_async(
                        archive_path.clone(),
                        serialized.into_bytes(),
                    )
                    .await
                    .map_err(|e| {
                        ToolError::ExecutionFailed(format!("Failed to write archive: {}", e))
                    })?;

                    json!({
                        "archived": archived_count,
                        "remaining": items.len(),
                        "path": archive_path.to_string_lossy(),
                    })
                }
            }
            other => {
                return Err(ToolError::ExecutionFailed(format!(
                    "Unknown operation: {}",
                    other
                )));
            }
        };

        // Persist changes (except for list which is read-only)
        if operation != "list" {
            tokio::fs::create_dir_all(&todo_dir).await.map_err(|e| {
                ToolError::ExecutionFailed(format!("Failed to create .kervan dir: {}", e))
            })?;
            let serialized = serde_json::to_string_pretty(&items)
                .map_err(|e| ToolError::ExecutionFailed(format!("Failed to serialize: {}", e)))?;
            crate::fs_atomic::write_atomic_async(todo_path.clone(), serialized.into_bytes())
                .await
                .map_err(|e| {
                    ToolError::ExecutionFailed(format!("Failed to write todo.json: {}", e))
                })?;
        }

        Ok(ToolResult {
            data: result,
            is_error: false,
        })
    }
}

#[cfg(test)]
#[path = "todo_write_tool_tests.rs"]
mod tests;
