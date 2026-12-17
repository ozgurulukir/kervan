use serde_json::json;
use std::sync::Arc;
use tokio::sync::watch;

use super::task_tool::TaskTool;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::kit::HeadlessEngineKit;
use crate::engine::task_manager::{BgTaskStatus, TaskManager};
use crate::mesh::extraction::canonicalize_existing_prefix;
use crate::tools::registry::ToolRegistry;
use crate::tools::trait_def::{ProgressSender, Tool, ToolContext};

struct DummyProgress;

#[async_trait::async_trait]
impl ProgressSender for DummyProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        max_retries: None,
        api_path: None,
    }))
}

fn make_test_context() -> ToolContext {
    let (_tx, rx) = watch::channel(false);
    ToolContext {
        cwd: std::path::PathBuf::from("/tmp"),
        model: "claude-sonnet-4-20250514".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    }
}

fn make_test_task_manager() -> (Arc<TaskManager>, Arc<ToolRegistry>) {
    let client = make_api_client();
    let registry = ToolRegistry::new(vec![]);
    let mgr = Arc::new(TaskManager::with_registry(
        client,
        registry.clone(),
        HeadlessEngineKit::for_test(),
    ));
    (mgr, registry)
}

#[tokio::test]
async fn test_task_tool_metadata_and_permissions() {
    let (mgr, _) = make_test_task_manager();
    let tool = TaskTool::new(mgr);

    assert_eq!(tool.name(), "TaskTool");
    assert!(tool.aliases().contains(&"task"));
    assert!(tool.aliases().contains(&"bg_task"));
    assert!(tool.aliases().contains(&"background_task"));

    let schema = tool.input_schema();
    assert_eq!(schema.schema_type, "object");
    let props = schema.properties.expect("properties should exist");
    assert!(props.get("operation").is_some());
    assert!(props.get("task_id").is_some());
    assert!(props.get("description").is_some());
    assert!(props.get("prompt").is_some());

    // Read-only tests
    assert!(tool.is_read_only(&json!({ "operation": "list" })));
    assert!(tool.is_read_only(&json!({ "operation": "status" })));
    assert!(tool.is_read_only(&json!({ "operation": "get" })));
    assert!(tool.is_read_only(&json!({ "operation": "info" })));
    assert!(!tool.is_read_only(&json!({ "operation": "start" })));
    assert!(!tool.is_read_only(&json!({ "operation": "stop" })));

    // Concurrency safe mirrors read-only
    assert!(tool.is_concurrency_safe(&json!({ "operation": "list" })));
    assert!(tool.is_concurrency_safe(&json!({ "operation": "status" })));
    assert!(!tool.is_concurrency_safe(&json!({ "operation": "start" })));

    let ctx = make_test_context();
    let perm_read = tool
        .check_permissions(&json!({ "operation": "list" }), &ctx)
        .await;
    assert!(matches!(
        perm_read,
        crate::tools::trait_def::ToolPermissionCheckResult::Allow { .. }
    ));

    let perm_write = tool
        .check_permissions(&json!({ "operation": "start" }), &ctx)
        .await;
    assert!(matches!(
        perm_write,
        crate::tools::trait_def::ToolPermissionCheckResult::Ask { .. }
    ));
}

#[tokio::test]
async fn test_task_lifecycle_start_status_list_stop() {
    let (mgr, _) = make_test_task_manager();
    let tool = TaskTool::new(mgr.clone());
    let ctx = make_test_context();
    let progress = DummyProgress;

    // 1. Initially empty
    let list_res = tool
        .call(json!({ "operation": "list" }), &ctx, &progress)
        .await
        .unwrap();
    assert_eq!(list_res.data.get("count").unwrap().as_u64().unwrap(), 0);

    // 2. Start a task
    let start_res = tool
        .call(
            json!({
                "operation": "start",
                "description": "Integration test run",
                "prompt": "run all tests"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(start_res.data.get("started").unwrap().as_bool(), Some(true));
    let task_id = start_res
        .data
        .get("task_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(task_id.len(), 8);

    // 3. Status inspection
    let status_res = tool
        .call(
            json!({
                "operation": "status",
                "task_id": task_id.clone()
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        status_res.data.get("id").unwrap().as_str(),
        Some(task_id.as_str())
    );
    assert_eq!(
        status_res.data.get("description").unwrap().as_str(),
        Some("Integration test run")
    );

    // 4. List contains started task
    let list_res = tool
        .call(json!({ "operation": "list" }), &ctx, &progress)
        .await
        .unwrap();
    assert_eq!(list_res.data.get("count").unwrap().as_u64().unwrap(), 1);

    // 5. Stop task
    let stop_res = tool
        .call(
            json!({
                "operation": "stop",
                "task_id": task_id.clone()
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(stop_res.data.get("stopped").unwrap().as_bool(), Some(true));

    // 6. Status is now Aborted
    let status_aborted = tool
        .call(
            json!({
                "operation": "status",
                "task_id": task_id.clone()
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    let status_str = format!("{:?}", status_aborted.data.get("status").unwrap());
    assert!(status_str.contains("Aborted"));
    let bg_task = mgr.get_task_status(&task_id).await.unwrap();
    assert_eq!(bg_task.status, BgTaskStatus::Aborted);
}

#[tokio::test]
async fn test_task_flexible_id_resolution() {
    let (mgr, _) = make_test_task_manager();
    let tool = TaskTool::new(mgr);
    let ctx = make_test_context();
    let progress = DummyProgress;

    let start_res = tool
        .call(
            json!({
                "operation": "start",
                "description": "Unique Benchmark Build",
                "prompt": "cargo bench"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    let task_id = start_res
        .data
        .get("task_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    // With task- prefix
    let res_task_prefix = tool
        .call(
            json!({ "operation": "status", "task_id": format!("task-{}", task_id) }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        res_task_prefix.data.get("id").unwrap().as_str(),
        Some(task_id.as_str())
    );

    // With # prefix
    let res_hash_prefix = tool
        .call(
            json!({ "operation": "status", "task_id": format!("#{}", task_id) }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        res_hash_prefix.data.get("id").unwrap().as_str(),
        Some(task_id.as_str())
    );

    // With 4-char prefix
    let prefix = &task_id[..4];
    let res_prefix = tool
        .call(
            json!({ "operation": "status", "task_id": prefix }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        res_prefix.data.get("id").unwrap().as_str(),
        Some(task_id.as_str())
    );

    // By description
    let res_desc = tool
        .call(
            json!({ "operation": "status", "task_id": "Unique Benchmark Build" }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        res_desc.data.get("id").unwrap().as_str(),
        Some(task_id.as_str())
    );

    // Unknown ID error
    let err_res = tool
        .call(
            json!({ "operation": "status", "task_id": "nonexistent" }),
            &ctx,
            &progress,
        )
        .await;
    assert!(err_res.is_err());
}

#[tokio::test]
async fn test_task_tool_anti_forkbomb_exclusion() {
    let (mgr, registry) = make_test_task_manager();
    let task_tool = Arc::new(TaskTool::new(mgr));
    registry.install_tail(vec![task_tool]);

    // Anti-forkbomb test: when TaskManager resolves tools for a child background task,
    // TaskTool must be excluded.
    let child_tools = registry.snapshot_without(&["TaskTool"]);
    assert!(
        child_tools.iter().all(|t| t.name() != "TaskTool"),
        "TaskTool must be excluded from child background task tools"
    );
}

#[tokio::test]
async fn test_task_tool_aliases_and_cwd_resolution() {
    let (mgr, _) = make_test_task_manager();
    let tool = TaskTool::new(mgr);
    let ctx = make_test_context();
    let progress = DummyProgress;

    // Use aliases: name instead of description, command instead of prompt, path instead of cwd
    let start_res = tool
        .call(
            json!({
                "operation": "create",
                "name": "Aliased Submodule Build",
                "command": "cargo build",
                "path": "submodule"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();

    let task_id = start_res
        .data
        .get("task_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    // Uppercase prefix TASK-
    let res_upper_prefix = tool
        .call(
            json!({
                "operation": "inspect",
                "id": format!("TASK-{}", task_id)
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        res_upper_prefix.data.get("id").unwrap().as_str(),
        Some(task_id.as_str())
    );

    // List with filter alias
    let list_res = tool
        .call(
            json!({
                "operation": "list",
                "filter": "Aliased"
            }),
            &ctx,
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(list_res.data.get("count").unwrap().as_u64().unwrap(), 1);
}

/// #1194: the operator approves the resolved directory, not the model's
/// spelling, and a traversal attempt is denied before any prompt is shown.
#[tokio::test]
async fn test_task_start_ask_discloses_resolved_cwd_and_denies_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = make_test_context();
    ctx.cwd = dir.path().to_path_buf();
    let (mgr, _) = make_test_task_manager();
    let tool = TaskTool::new(mgr);

    let input = json!({
        "operation": "start",
        "description": "contained",
        "prompt": "echo ok",
        "path": "./build/../work"
    });
    let check = tool.check_permissions(&input, &ctx).await;
    match check {
        crate::tools::trait_def::ToolPermissionCheckResult::Ask { message, .. } => {
            assert!(message.contains("resolved cwd"), "{message}");
            // Windows canonicalization normalizes drive-letter case and short
            // names; compare the same spelling the prompt actually publishes.
            let expected = canonicalize_existing_prefix(&dir.path().join("work"));
            assert!(
                message.contains(&expected.to_string_lossy().to_string()),
                "{message}"
            );
        }
        other => panic!("expected Ask for start, got {other:?}"),
    }

    for outside in [json!("../escape"), json!("/etc")] {
        let bad = json!({
            "operation": "start",
            "description": "escape",
            "prompt": "echo bad",
            "cwd": outside
        });
        let denied = tool.check_permissions(&bad, &ctx).await;
        assert!(
            matches!(
                denied,
                crate::tools::trait_def::ToolPermissionCheckResult::Deny { .. }
            ),
            "traversal must be denied: {bad}"
        );
        // A headless bypass skips the prompt but never the containment check.
        let res = tool.call(bad, &ctx, &DummyProgress).await;
        assert!(res.is_err(), "headless start must fail closed outside root");
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("outside the allowed workspace"));
    }
    assert!(tool.prompt().contains("resolved workspace cwd"));
}

/// The containment helper must publish the canonical spelling on every host,
/// not only Unix (where its dedicated test module lives).
#[test]
fn task_cwd_resolution_publishes_canonical_spelling_on_every_host() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = make_test_context();
    ctx.cwd = dir.path().to_path_buf();
    let input = json!({
        "operation": "start",
        "description": "contained",
        "prompt": "echo ok",
        "path": "./build/../work"
    });
    let resolved = super::task_tool_path::resolve_task_cwd(&input, &ctx)
        .expect("a path inside the workspace resolves");
    assert_eq!(
        resolved,
        canonicalize_existing_prefix(&dir.path().join("work"))
    );
}
