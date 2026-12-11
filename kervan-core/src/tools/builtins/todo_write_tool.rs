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
    /// store this tool writes (#1059). `None` when no file exists — the
    /// caller reads that as "no pending-work source on this surface".
    pub async fn open_todo_count(cwd: &std::path::Path) -> Option<u32> {
        let content = tokio::fs::read_to_string(cwd.join(".kervan").join("todo.json"))
            .await
            .ok()?;
        let items: Vec<TodoItem> = serde_json::from_str(&content).ok()?;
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
        "Manage a project TODO list. Supports add, complete, remove, list (with status/since/limit/offset filters), and archive operations."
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
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::TempDir;

    struct NoopProgress;
    #[async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _id: &str, _data: Value) {}
    }

    fn make_context(cwd: std::path::PathBuf) -> ToolContext {
        let (_tx, rx) = tokio::sync::watch::channel(false);
        ToolContext {
            cwd,
            model: "test".to_string(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    #[test]
    fn test_tool_name() {
        let tool = TodoWriteTool::new();
        assert_eq!(tool.name(), "TodoWriteTool");
    }

    #[test]
    fn test_tool_aliases() {
        let tool = TodoWriteTool::new();
        assert_eq!(tool.aliases(), vec!["Todo"]);
    }

    #[tokio::test]
    async fn test_add_item() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({"operation": "add", "text": "Write tests", "priority": "high"}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["total"], 1);
        assert_eq!(result.data["added"]["text"], "Write tests");
        assert_eq!(result.data["added"]["priority"], "high");
        assert_eq!(result.data["added"]["completed"], false);
    }

    #[tokio::test]
    async fn test_list_empty() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"operation": "list"}), &ctx, &progress)
            .await
            .unwrap();

        assert_eq!(result.data["total"], 0);
        assert_eq!(result.data["items"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn test_add_then_complete() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        tool.call(
            json!({"operation": "add", "text": "Task 1"}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        let result = tool
            .call(
                json!({"operation": "complete", "index": 0}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["completed"]["completed"], true);
    }

    #[tokio::test]
    async fn test_add_then_remove() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        tool.call(
            json!({"operation": "add", "text": "Task 1"}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        let result = tool
            .call(json!({"operation": "remove", "index": 0}), &ctx, &progress)
            .await
            .unwrap();

        assert!(!result.is_error);
        assert_eq!(result.data["total"], 0);
        assert_eq!(result.data["removed"]["text"], "Task 1");
    }

    #[tokio::test]
    async fn test_complete_out_of_bounds() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        let result = tool
            .call(
                json!({"operation": "complete", "index": 0}),
                &ctx,
                &progress,
            )
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_remove_out_of_bounds() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"operation": "remove", "index": 5}), &ctx, &progress)
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_add_missing_text() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        let result = tool
            .call(json!({"operation": "add"}), &ctx, &progress)
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_corrupt_todo_json_is_not_silently_reset() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        let todo_path = tmp.path().join(".kervan").join("todo.json");
        std::fs::create_dir_all(todo_path.parent().unwrap()).unwrap();
        std::fs::write(&todo_path, "{not valid json").unwrap();

        let result = tool
            .call(
                json!({"operation": "add", "text": "New task"}),
                &ctx,
                &progress,
            )
            .await;
        assert!(result.is_err());

        // Corrupt content must be left in place for manual recovery
        assert_eq!(
            std::fs::read_to_string(&todo_path).unwrap(),
            "{not valid json"
        );
    }

    #[test]
    fn test_todo_is_read_only_and_concurrency_safe() {
        let tool = TodoWriteTool::new();
        assert!(tool.is_read_only(&json!({ "operation": "list" })));
        assert!(tool.is_concurrency_safe(&json!({ "operation": "list" })));

        assert!(!tool.is_read_only(&json!({ "operation": "add", "text": "Do laundry" })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "add", "text": "Do laundry" })));

        assert!(!tool.is_read_only(&json!({ "operation": "complete", "index": 0 })));
        assert!(!tool.is_concurrency_safe(&json!({ "operation": "complete", "index": 0 })));

        assert!(!tool.is_read_only(&json!({})));
        assert!(!tool.is_concurrency_safe(&json!({})));
    }

    #[tokio::test]
    async fn test_filtered_list_preserves_indices_and_pagination() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        // Add 4 tasks
        for i in 0..4 {
            tool.call(
                json!({"operation": "add", "text": format!("Task {}", i)}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        }

        // Complete task 1 and 3
        tool.call(
            json!({"operation": "complete", "index": 1}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
        tool.call(
            json!({"operation": "complete", "index": 3}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        // Filter open tasks
        let res_open = tool
            .call(
                json!({"operation": "list", "status": "open"}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(res_open.data["total"], 2);
        assert_eq!(res_open.data["total_all"], 4);
        let open_items = res_open.data["items"].as_array().unwrap();
        assert_eq!(open_items.len(), 2);
        // Task 0 has index 0
        assert_eq!(open_items[0]["index"], 0);
        assert_eq!(open_items[0]["text"], "Task 0");
        // Task 2 has index 2 (NOT renumbered to 1!)
        assert_eq!(open_items[1]["index"], 2);
        assert_eq!(open_items[1]["text"], "Task 2");

        // Complete task 2 using its reported index 2
        let complete_res = tool
            .call(
                json!({"operation": "complete", "index": open_items[1]["index"]}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert!(!complete_res.is_error);

        // Pagination test: offset 1, limit 1 on open tasks (only Task 0 is open now)
        let res_page = tool
            .call(
                json!({"operation": "list", "status": "all", "offset": 1, "limit": 2}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(res_page.data["total"], 4);
        assert_eq!(res_page.data["total_all"], 4);
        let page_items = res_page.data["items"].as_array().unwrap();
        assert_eq!(page_items.len(), 2);
        assert_eq!(page_items[0]["index"], 1);
        assert_eq!(page_items[1]["index"], 2);
    }

    #[tokio::test]
    async fn test_archive_operation() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        // Add 3 tasks
        for i in 0..3 {
            tool.call(
                json!({"operation": "add", "text": format!("Task {}", i)}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        }

        // Complete task 0 and 2
        tool.call(
            json!({"operation": "complete", "index": 0}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
        tool.call(
            json!({"operation": "complete", "index": 2}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        // Archive completed tasks
        let res_archive = tool
            .call(json!({"operation": "archive"}), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(res_archive.data["archived"], 2);
        assert_eq!(res_archive.data["remaining"], 1);
        assert!(res_archive.data["path"].is_string());

        // Verify remaining items in live todo.json
        let res_list = tool
            .call(json!({"operation": "list"}), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(res_list.data["total"], 1);
        assert_eq!(res_list.data["items"][0]["text"], "Task 1");
        assert_eq!(res_list.data["items"][0]["completed"], false);

        // Archiving again with nothing completed yields 0 archived
        let res_archive_empty = tool
            .call(json!({"operation": "archive"}), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(res_archive_empty.data["archived"], 0);
        assert_eq!(res_archive_empty.data["remaining"], 1);
        assert!(res_archive_empty.data["path"].is_null());
    }

    #[tokio::test]
    async fn test_corrupt_archive_is_not_silently_reset() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        tool.call(
            json!({"operation": "add", "text": "Task 0"}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
        tool.call(
            json!({"operation": "complete", "index": 0}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        let kervan_dir = tmp.path().join(".kervan");
        let date_str = chrono::Utc::now().format("%Y%m%d").to_string();
        let archive_path = kervan_dir.join(format!("todo-archive-{}.json", date_str));
        std::fs::create_dir_all(&kervan_dir).unwrap();
        std::fs::write(&archive_path, "{not valid json").unwrap();

        let result = tool
            .call(json!({"operation": "archive"}), &ctx, &progress)
            .await;
        assert!(
            result.is_err(),
            "a corrupt archive must abort the operation"
        );

        // The corrupt bytes stay in place for manual recovery, and the
        // completed item remains in the live list (the archive was aborted).
        assert_eq!(
            std::fs::read_to_string(&archive_path).unwrap(),
            "{not valid json"
        );
        let list = tool
            .call(json!({"operation": "list"}), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(list.data["total"], 1);
    }

    #[tokio::test]
    async fn test_failed_second_write_does_not_duplicate_archive() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        for i in 0..2 {
            tool.call(
                json!({"operation": "add", "text": format!("Task {}", i)}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        }
        tool.call(
            json!({"operation": "complete", "index": 0}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
        tool.call(
            json!({"operation": "complete", "index": 1}),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

        let kervan_dir = tmp.path().join(".kervan");
        let todo_path = kervan_dir.join("todo.json");
        let date_str = chrono::Utc::now().format("%Y%m%d").to_string();
        let archive_path = kervan_dir.join(format!("todo-archive-{}.json", date_str));

        // Simulate a prior archive run that committed the archive write but
        // failed to commit todo.json: the completed items now live in BOTH
        // files. Re-archiving must not append them a second time.
        let live = std::fs::read_to_string(&todo_path).unwrap();
        std::fs::write(&archive_path, &live).unwrap();

        let res = tool
            .call(json!({"operation": "archive"}), &ctx, &progress)
            .await
            .unwrap();
        assert_eq!(res.data["archived"], 0);

        let archived: Vec<TodoItem> =
            serde_json::from_str(&std::fs::read_to_string(&archive_path).unwrap()).unwrap();
        assert_eq!(
            archived.len(),
            2,
            "completed items must appear exactly once in the archive"
        );

        // The live todo.json is now committed with only open items (none left).
        let live_after: Vec<TodoItem> =
            serde_json::from_str(&std::fs::read_to_string(&todo_path).unwrap()).unwrap();
        assert!(live_after.is_empty());
    }

    #[tokio::test]
    async fn test_list_huge_offset_and_limit_do_not_overflow() {
        let tmp = TempDir::new().unwrap();
        let tool = TodoWriteTool::new();
        let ctx = make_context(tmp.path().to_path_buf());
        let progress = NoopProgress;

        for i in 0..2 {
            tool.call(
                json!({"operation": "add", "text": format!("Task {}", i)}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        }

        // A huge offset past the list length yields an empty page, no panic.
        let result = tool
            .call(
                json!({"operation": "list", "offset": u64::MAX}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(result.data["items"].as_array().unwrap().len(), 0);

        // An in-range offset with a huge limit would overflow `offset + limit`
        // on 64-bit (debug builds panic) without saturating_add.
        let result = tool
            .call(
                json!({"operation": "list", "offset": 1, "limit": u64::MAX}),
                &ctx,
                &progress,
            )
            .await
            .unwrap();
        assert_eq!(result.data["total"], 2);
        assert_eq!(result.data["items"].as_array().unwrap().len(), 1);
        assert_eq!(result.data["items"][0]["index"], 1);
    }
}
