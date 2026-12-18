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

/// Write a todo store with two open items and one completed item.
fn write_todo_store(cwd: &std::path::Path) {
    let dir = cwd.join(".kervan");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("todo.json"),
        r#"[
            {"text":"open one","completed":false,"priority":"high","created_at":"2026-12-12T00:00:00Z"},
            {"text":"done one","completed":true,"priority":"low","created_at":"2026-12-12T00:00:00Z"},
            {"text":"open two","completed":false,"priority":"medium","created_at":"2026-12-12T00:00:00Z"}
        ]"#,
    )
    .unwrap();
}

/// (#1074) A store written after `since` counts its open items.
#[tokio::test]
async fn open_todo_count_written_since_fresh_store_counts_open_items() {
    let tmp = TempDir::new().unwrap();
    write_todo_store(tmp.path());
    let since = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    assert_eq!(
        TodoWriteTool::open_todo_count_written_since(tmp.path(), since).await,
        Some(2)
    );
}

/// (#1074) A store last written before `since` is an earlier query's
/// leftovers: it reports `Some(0)`, not its stale open count.
#[tokio::test]
async fn open_todo_count_written_since_stale_store_reports_zero() {
    let tmp = TempDir::new().unwrap();
    write_todo_store(tmp.path());
    let since = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    assert_eq!(
        TodoWriteTool::open_todo_count_written_since(tmp.path(), since).await,
        Some(0)
    );
}

/// (#1074) No store file reads as `None` ("no pending-work source").
#[tokio::test]
async fn open_todo_count_written_since_missing_store_is_none() {
    let tmp = TempDir::new().unwrap();
    let since = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    assert_eq!(
        TodoWriteTool::open_todo_count_written_since(tmp.path(), since).await,
        None
    );
}

/// (#1074) A corrupt store also reads as `None` (fail-closed), never
/// as a count and never as a panic.
#[tokio::test]
async fn open_todo_count_written_since_corrupt_store_is_none() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join(".kervan");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("todo.json"), "not json at all").unwrap();
    let since = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    assert_eq!(
        TodoWriteTool::open_todo_count_written_since(tmp.path(), since).await,
        None
    );
}

/// (#1074 item 3) The freshness check is strictly `mtime < since`: a store
/// whose mtime equals `since` still counts, one written after it does not.
/// Pins the operator so a future `<=` swap is caught. The four behavioural
/// arms (fresh/stale/missing/corrupt) above are the #1117 evidence; this
/// adds the exact boundary that decision rests on.
#[tokio::test]
async fn open_todo_count_written_since_mtime_boundary_is_inclusive() {
    let tmp = TempDir::new().unwrap();
    write_todo_store(tmp.path());
    let mtime = std::fs::metadata(tmp.path().join(".kervan").join("todo.json"))
        .unwrap()
        .modified()
        .unwrap();
    // Exactly at the write time: still this query's store.
    assert_eq!(
        TodoWriteTool::open_todo_count_written_since(tmp.path(), mtime).await,
        Some(2)
    );
    // One full second later (avoids filesystem timestamp granularity):
    // an earlier query's leftovers.
    let later = mtime + std::time::Duration::from_secs(1);
    assert_eq!(
        TodoWriteTool::open_todo_count_written_since(tmp.path(), later).await,
        Some(0)
    );
}
