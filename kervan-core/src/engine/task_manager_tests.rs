//! Tests extracted from `task_manager.rs` (#1105 file-length ratchet):
//! test lines leave the production cap; production code is unchanged.

use super::*;
use crate::api::protocol::ApiClientConfig;

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }))
}

#[tokio::test]
async fn test_create_task_returns_id() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let task_id = manager
        .create_task(
            "test task".to_string(),
            "do something".to_string(),
            std::path::PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
        )
        .await;

    assert!(!task_id.is_empty());
    assert_eq!(task_id.len(), 8); // UUID first 8 chars
}

/// #1087: background tasks inherit the kit's headless permission
/// bridge — with `teams.tool_permissions = inherit` the operator's
/// allow rules apply to TaskTool tasks exactly as to team sub-agents.
/// A kit without a bridge (read_only default) keeps `None`.
#[test]
fn test_task_engine_config_inherits_kit_permission_bridge() {
    let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
    assert!(kit.permission.is_none(), "test kit ships without a bridge");

    let manager = Arc::new(tokio::sync::RwLock::new(
        crate::permissions::manager::PermissionManager::new(Default::default()),
    ));
    kit.permission = Some(crate::permissions::PermissionBridge::headless(
        Arc::clone(&manager),
        Arc::new(std::sync::RwLock::new(Vec::new())),
        Arc::new(std::sync::RwLock::new(Vec::new())),
    ));

    let config = task_engine_config(
        "task-1",
        &kit,
        vec![],
        make_api_client(),
        "claude-sonnet-4-20250514".to_string(),
        std::path::PathBuf::from("/tmp"),
        None,
    );
    let carried = config
        .services
        .permission
        .expect("kit bridge must flow into background tasks");
    assert!(
        !carried.interactive,
        "headless bridge stays non-interactive"
    );
    assert!(Arc::ptr_eq(&carried.manager, &manager), "same manager");
}

#[tokio::test]
async fn test_list_tasks_after_create() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let task_id = manager
        .create_task(
            "test task".to_string(),
            "do something".to_string(),
            std::path::PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
        )
        .await;

    let tasks = manager.list_tasks().await;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, task_id);
    assert_eq!(tasks[0].description, "test task");
}

#[tokio::test]
async fn test_get_task_status() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let task_id = manager
        .create_task(
            "test task".to_string(),
            "do something".to_string(),
            std::path::PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
        )
        .await;

    let task = manager.get_task_status(&task_id).await;
    assert!(task.is_some());
    let task = task.unwrap();
    assert_eq!(task.id, task_id);
    assert_eq!(task.description, "test task");
}

#[tokio::test]
async fn test_get_task_status_not_found() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let task = manager.get_task_status("nonexistent").await;
    assert!(task.is_none());
}

#[tokio::test]
async fn test_stop_task() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let task_id = manager
        .create_task(
            "test task".to_string(),
            "do something".to_string(),
            std::path::PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
        )
        .await;

    let stopped = manager.stop_task(&task_id).await;
    assert!(stopped);

    // The spawned engine observes the signal: after the stop, the task
    // finalizes (never Running again) and the abort handle is removed,
    // so a second stop reports false.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let task = manager.get_task_status(&task_id).await.unwrap();
        if task.completed_at.is_some() {
            assert!(matches!(task.status, BgTaskStatus::Aborted));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task never finalized after stop"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // The abort handle is removed just after finalization; poll until
    // the second stop reports false (nothing left to signal).
    loop {
        if !manager.stop_task(&task_id).await {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "abort handle never removed after finalization"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let task = manager.get_task_status(&task_id).await.unwrap();
    assert_eq!(task.status, BgTaskStatus::Aborted);
    assert!(task.completed_at.is_some());
}

#[tokio::test]
async fn test_stop_nonexistent_task() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let stopped = manager.stop_task("nonexistent").await;
    assert!(!stopped);
}

#[tokio::test]
async fn test_list_empty_tasks() {
    let api_client = make_api_client();
    let tools: Vec<Arc<dyn Tool>> = vec![];
    let manager = TaskManager::new(
        api_client,
        tools,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );

    let tasks = manager.list_tasks().await;
    assert!(tasks.is_empty());
}

#[tokio::test]
async fn test_background_task_serialization() {
    let task = BackgroundTask {
        id: "abc12345".to_string(),
        description: "test".to_string(),
        status: BgTaskStatus::Running,
        created_at: "2024-01-01T00:00:00Z".to_string(),
        completed_at: None,
        result: None,
        on_completion: None,
    };
    let json = serde_json::to_value(&task).unwrap();
    assert_eq!(json["id"], "abc12345");
    assert_eq!(json["status"], "Running");

    let failed = BackgroundTask {
        status: BgTaskStatus::Failed("oops".to_string()),
        ..task
    };
    let json = serde_json::to_value(&failed).unwrap();
    assert_eq!(json["status"]["Failed"], "oops");
}

#[tokio::test]
async fn test_notify_wake_publishes_terminal_status() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(crate::engine::wake::WakeManager::new_with_path(
        dir.path().join("wake.json"),
    ));
    wake.add_subscription(
        "on-task-done".to_string(),
        "task.*".to_string(),
        "react".to_string(),
        None,
        Some(0),
        None,
        None,
    )
    .await
    .unwrap();
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fired_clone = Arc::clone(&fired);
    let runner: crate::engine::wake::WakeRunner = Arc::new(move |_: String, _: Option<String>| {
        fired_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(async move { "done".to_string() })
    });
    wake.set_runner(runner);

    TaskManager::notify_wake(
        Some(&wake),
        "t1",
        "build docs",
        &BgTaskStatus::Completed,
        "all good",
        None,
        None,
    )
    .await;
    for _ in 0..100 {
        if fired.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Aborted tasks never wake anyone.
    TaskManager::notify_wake(
        Some(&wake),
        "t2",
        "build docs",
        &BgTaskStatus::Aborted,
        "",
        None,
        None,
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_notify_wake_inline_hook_runs_follow_up() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(crate::engine::wake::WakeManager::new_with_path(
        dir.path().join("wake.json"),
    ));
    let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompts_clone = Arc::clone(&prompts);
    let runner: crate::engine::wake::WakeRunner = Arc::new(move |prompt: String, _| {
        prompts_clone.lock().unwrap().push(prompt);
        tokio::spawn(async move { "ok".to_string() })
    });
    wake.set_runner(runner);

    TaskManager::notify_wake(
        Some(&wake),
        "t9",
        "nightly sweep",
        &BgTaskStatus::Failed("boom".to_string()),
        "partial output",
        Some("triage the failure"),
        None,
    )
    .await;
    for _ in 0..100 {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let follow_up = prompts.lock().unwrap()[0].clone();
    assert!(follow_up.starts_with("triage the failure"));
    assert!(follow_up.contains("finished with status: failed: boom"));
    assert!(follow_up.contains("partial output"));
}

#[tokio::test]
async fn test_notify_wake_hook_by_subscription_name_targets_only_it() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(crate::engine::wake::WakeManager::new_with_path(
        dir.path().join("wake.json"),
    ));
    // The targeted subscription does NOT match task.* — trigger ignores
    // the pattern, and pattern subscribers must not double-fire.
    wake.add_subscription(
        "handoff".to_string(),
        "team.completed".to_string(),
        "take over".to_string(),
        None,
        Some(0),
        None,
        None,
    )
    .await
    .unwrap();
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fired_clone = Arc::clone(&fired);
    let runner: crate::engine::wake::WakeRunner = Arc::new(move |_: String, _| {
        fired_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(async move { "ok".to_string() })
    });
    wake.set_runner(runner);

    TaskManager::notify_wake(
        Some(&wake),
        "t3",
        "sweep",
        &BgTaskStatus::Completed,
        "out",
        Some("handoff"),
        None,
    )
    .await;
    for _ in 0..100 {
        if fired.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_notify_wake_named_hook_with_matching_pattern_fires_once() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(crate::engine::wake::WakeManager::new_with_path(
        dir.path().join("wake.json"),
    ));
    // The named subscription's pattern ALSO matches task.completed. If
    // the hook path ever published AND triggered, this would fire twice.
    wake.add_subscription(
        "handoff".to_string(),
        "task.*".to_string(),
        "take over".to_string(),
        None,
        Some(0),
        None,
        None,
    )
    .await
    .unwrap();
    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fired_clone = Arc::clone(&fired);
    let runner: crate::engine::wake::WakeRunner = Arc::new(move |_: String, _| {
        fired_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(async move { "ok".to_string() })
    });
    wake.set_runner(runner);

    TaskManager::notify_wake(
        Some(&wake),
        "t4",
        "sweep",
        &BgTaskStatus::Completed,
        "out",
        Some("handoff"),
        None,
    )
    .await;
    for _ in 0..100 {
        if fired.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(fired.load(std::sync::atomic::Ordering::SeqCst), 1);
}
// ── #382: trajectory attribution on background tasks ────────────────

#[test]
fn background_task_config_carries_task_id() {
    let kit = crate::engine::kit::HeadlessEngineKit::for_test();
    let api_client = make_api_client();
    let config = super::task_engine_config(
        "ab12cd34",
        &kit,
        vec![],
        api_client,
        "claude-sonnet-4-20250514".to_string(),
        std::path::PathBuf::from("/tmp"),
        None,
    );

    assert_eq!(config.task_id.as_deref(), Some("ab12cd34"));
    assert!(
        config.team_id.is_none(),
        "a background task is not a team sub-agent"
    );
    assert_eq!(
        config.agent_label.as_deref(),
        Some("background-task:ab12cd34")
    );
}

// ── #424: terminal-task eviction + result-free list projection ───────

fn make_task(id: &str, status: BgTaskStatus, completed_at: Option<String>) -> BackgroundTask {
    BackgroundTask {
        id: id.to_string(),
        description: format!("task {id}"),
        status,
        created_at: "2024-01-01T00:00:00+00:00".to_string(),
        completed_at,
        result: Some(format!("full output of {id}")),
        on_completion: None,
    }
}

#[tokio::test]
async fn running_health_counts_only_running_tasks_and_reports_oldest_age() {
    let api_client = make_api_client();
    let manager = TaskManager::new(
        api_client,
        vec![],
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );
    assert_eq!(manager.running_health().await, (0, None));

    let old = (chrono::Utc::now() - chrono::Duration::seconds(120)).to_rfc3339();
    let fresh = chrono::Utc::now().to_rfc3339();
    {
        let mut tasks = manager.tasks.write().await;
        let mut running_old = make_task("old", BgTaskStatus::Running, None);
        running_old.created_at = old;
        let mut running_new = make_task("new", BgTaskStatus::Running, None);
        running_new.created_at = fresh;
        tasks.insert("old".to_string(), running_old);
        tasks.insert("new".to_string(), running_new);
        tasks.insert(
            "done".to_string(),
            make_task("done", BgTaskStatus::Completed, None),
        );
    }
    let (running, oldest) = manager.running_health().await;
    assert_eq!(running, 2, "completed task must not count as running");
    let age = oldest.expect("a running task has an age");
    assert!(
        (115..=125).contains(&age),
        "oldest age {age} should track 120s"
    );
}

#[test]
fn evict_terminal_tasks_keeps_most_recent_past_cap() {
    let mut tasks = HashMap::new();
    // 25 terminal tasks (one Failed among them) with strictly increasing
    // completion times, plus one Running task that must never be evicted.
    for i in 0..25u32 {
        let status = if i == 0 {
            BgTaskStatus::Failed("boom".to_string())
        } else {
            BgTaskStatus::Completed
        };
        let id = format!("t{i:02}");
        tasks.insert(
            id.clone(),
            make_task(&id, status, Some(format!("2024-01-01T00:00:{i:02}+00:00"))),
        );
    }
    tasks.insert(
        "running".to_string(),
        make_task("running", BgTaskStatus::Running, None),
    );

    evict_terminal_tasks(&mut tasks);

    // Cap + the running task; the 5 oldest terminal tasks are gone.
    assert_eq!(tasks.len(), MAX_TERMINAL_TASKS + 1);
    assert!(tasks.contains_key("running"));
    for i in 0..5u32 {
        assert!(!tasks.contains_key(&format!("t{i:02}")), "t{i:02} evicted");
    }
    for i in 5..25u32 {
        assert!(tasks.contains_key(&format!("t{i:02}")), "t{i:02} kept");
    }
}

#[test]
fn evict_terminal_tasks_noop_under_cap() {
    let mut tasks = HashMap::new();
    for i in 0..MAX_TERMINAL_TASKS {
        let id = format!("t{i:02}");
        tasks.insert(
            id.clone(),
            make_task(
                &id,
                BgTaskStatus::Completed,
                Some("2024-01-01T00:00:00+00:00".to_string()),
            ),
        );
    }

    evict_terminal_tasks(&mut tasks);

    assert_eq!(tasks.len(), MAX_TERMINAL_TASKS);
    for i in 0..MAX_TERMINAL_TASKS {
        assert!(tasks.contains_key(&format!("t{i:02}")));
    }
}

#[test]
fn without_result_strips_output_but_keeps_status() {
    let task = make_task(
        "t1",
        BgTaskStatus::Completed,
        Some("2024-01-01T00:00:00+00:00".to_string()),
    );

    let summary = task.clone().without_result();
    assert_eq!(summary.result, None);
    assert_eq!(summary.status, BgTaskStatus::Completed);
    assert_eq!(summary.id, task.id);
    assert_eq!(summary.description, task.description);

    // Wire shape stays coherent with the ts-ipc BackgroundTaskPayload:
    // `result` is still present (as null), never an absent key.
    let json = serde_json::to_value(&summary).unwrap();
    assert_eq!(json["result"], serde_json::Value::Null);
    assert_eq!(json["status"], "Completed");
}

#[tokio::test]
async fn list_tasks_summary_keeps_metadata_and_drops_result() {
    let manager = TaskManager::new(
        make_api_client(),
        vec![],
        crate::engine::kit::HeadlessEngineKit::for_test(),
    );
    let task_id = manager
        .create_task(
            "summary projection".to_string(),
            "do something".to_string(),
            std::path::PathBuf::from("/tmp"),
            "claude-sonnet-4-20250514".to_string(),
        )
        .await;

    let tasks = manager.list_tasks_summary().await;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, task_id);
    assert_eq!(tasks[0].description, "summary projection");
    assert_eq!(tasks[0].result, None);
    assert_eq!(tasks[0].status, BgTaskStatus::Running);
}

// ── #1391: background children share SUBAGENT_EXCLUDED_TOOLS ─────────

struct NamedTool {
    name: String,
    aliases: Vec<String>,
}

impl NamedTool {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            aliases: vec![],
        }
    }

    fn with_aliases(mut self, aliases: &[&str]) -> Self {
        self.aliases = aliases.iter().map(|s| s.to_string()).collect();
        self
    }
}

#[async_trait::async_trait]
impl Tool for NamedTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn aliases(&self) -> Vec<&str> {
        self.aliases.iter().map(String::as_str).collect()
    }

    fn input_schema(&self) -> crate::tools::trait_def::JsonSchema {
        crate::tools::trait_def::JsonSchema {
            schema_type: "object".to_string(),
            properties: None,
            required: None,
            description: None,
        }
    }

    fn prompt(&self) -> String {
        format!("fake {}", self.name)
    }

    async fn call(
        &self,
        _input: serde_json::Value,
        _context: &crate::tools::trait_def::ToolContext,
        _progress: &dyn crate::tools::trait_def::ProgressSender,
    ) -> Result<crate::tools::trait_def::ToolResult, crate::tools::trait_def::ToolError> {
        unreachable!("tool resolution tests never invoke a tool")
    }
}

#[test]
fn subagent_excluded_tools_blocks_background_session_and_team_spawning() {
    let excluded = crate::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS;
    for name in [
        "CronTool",
        "WakeTool",
        "TeamTool",
        "AgentTool",
        "TaskTool",
        "MemoryTool",
        "Evolve",
        "ToolSearchTool",
    ] {
        assert!(
            excluded.contains(&name),
            "{name} must be excluded from background children"
        );
    }
}

#[test]
fn background_child_tools_applies_subagent_exclusions_to_both_sources() {
    use crate::tools::registry::{ToolRegistry, ToolSource};

    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(NamedTool::new("Shell")),
        Arc::new(NamedTool::new("FileRead")),
    ];
    for excluded in crate::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS {
        tools.push(Arc::new(NamedTool::new(excluded)));
        // Alias-registered or case-variant instances must not slip through.
        tools.push(Arc::new(
            NamedTool::new(&format!("Custom{}", excluded.to_ascii_lowercase()))
                .with_aliases(&[excluded]),
        ));
    }

    let from_static: Vec<String> = background_child_tools(&ToolSource::Static(tools.clone()))
        .iter()
        .map(|t| t.name().to_string())
        .collect();
    assert_eq!(from_static, vec!["Shell", "FileRead"]);

    let registry = ToolRegistry::new(tools);
    let from_registry: Vec<String> = background_child_tools(&ToolSource::Registry(registry))
        .iter()
        .map(|t| t.name().to_string())
        .collect();
    assert_eq!(from_registry, vec!["Shell", "FileRead"]);
}

#[test]
fn task_engine_config_propagates_caller_node_urn() {
    let config = task_engine_config(
        "bg123456",
        &crate::engine::kit::HeadlessEngineKit::for_test(),
        vec![],
        make_api_client(),
        "claude-sonnet-4-20250514".to_string(),
        std::path::PathBuf::from("/tmp"),
        Some("urn:kervan:node:caller-7".to_string()),
    );
    assert_eq!(
        config.services.caller_node_urn.as_deref(),
        Some("urn:kervan:node:caller-7")
    );
}

#[tokio::test]
async fn completion_hook_survives_child_toolbelt_exclusion() {
    // The child engine cannot register its own wake/cron subscriptions, but
    // `on_completion` runs in a fresh wake session via the wake manager.
    let child_tools = background_child_tools(&crate::tools::registry::ToolSource::Static(vec![
        Arc::new(NamedTool::new("CronTool")),
        Arc::new(NamedTool::new("WakeTool")),
        Arc::new(NamedTool::new("Shell")),
    ]));
    assert_eq!(
        child_tools.iter().map(|t| t.name()).collect::<Vec<_>>(),
        vec!["Shell"]
    );

    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(crate::engine::wake::WakeManager::new_with_path(
        dir.path().join("wake.json"),
    ));
    let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prompts_clone = Arc::clone(&prompts);
    wake.set_runner(Arc::new(move |prompt: String, _| {
        prompts_clone.lock().unwrap().push(prompt);
        tokio::spawn(async move { "ok".to_string() })
    }));

    TaskManager::notify_wake(
        Some(&wake),
        "t7",
        "nightly sweep",
        &BgTaskStatus::Completed,
        "out",
        Some("file the report"),
        None,
    )
    .await;
    for _ in 0..100 {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(prompts.lock().unwrap()[0].starts_with("file the report"));
}

/// Loopback Anthropic SSE server: first request asks for `Probe`, subsequent
/// ones finish the turn. No real API or daemon socket is contacted.
fn spawn_probe_sse_server() -> String {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn frame(payload: &str) -> String {
        format!("data: {payload}\n\n")
    }
    let tool_turn = [
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"Probe","id":"tu1"}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        r#"{"type":"message_stop"}"#,
    ]
    .iter()
    .map(|p| frame(p))
    .collect::<String>();
    let text_turn = [
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#,
        r#"{"type":"message_stop"}"#,
    ]
    .iter()
    .map(|p| frame(p))
    .collect::<String>();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = AtomicUsize::new(0);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            // Drain headers + Content-Length body so reqwest never sees a reset.
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        header_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                    }
                }
            }
            if let Some(end) = header_end {
                let headers = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                let want = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                let mut have = buf.len() - end;
                while have < want {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => have += n,
                    }
                }
            }
            let body = if requests.fetch_add(1, Ordering::SeqCst) == 0 {
                &tool_turn
            } else {
                &text_turn
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    format!("http://{addr}")
}

struct CallerCapturingTool {
    seen: Arc<std::sync::Mutex<Vec<Option<String>>>>,
}

#[async_trait::async_trait]
impl Tool for CallerCapturingTool {
    fn name(&self) -> &str {
        "Probe"
    }
    fn input_schema(&self) -> crate::tools::trait_def::JsonSchema {
        crate::tools::trait_def::JsonSchema {
            schema_type: "object".to_string(),
            properties: None,
            required: None,
            description: None,
        }
    }
    fn prompt(&self) -> String {
        "Records the caller URN it observes".to_string()
    }
    fn is_read_only(&self, _input: &serde_json::Value) -> bool {
        true
    }
    fn is_concurrency_safe(&self, _input: &serde_json::Value) -> bool {
        true
    }
    async fn call(
        &self,
        _input: serde_json::Value,
        context: &crate::tools::trait_def::ToolContext,
        _progress: &dyn crate::tools::trait_def::ProgressSender,
    ) -> Result<crate::tools::trait_def::ToolResult, crate::tools::trait_def::ToolError> {
        self.seen
            .lock()
            .unwrap()
            .push(context.caller_node_urn.clone());
        Ok(crate::tools::trait_def::ToolResult {
            data: serde_json::json!({ "ok": true }),
            is_error: false,
        })
    }
    async fn check_permissions(
        &self,
        _input: &serde_json::Value,
        _context: &crate::tools::trait_def::ToolContext,
    ) -> crate::tools::trait_def::ToolPermissionCheckResult {
        crate::tools::trait_def::ToolPermissionCheckResult::Allow {
            updated_input: serde_json::Value::Null,
        }
    }
}

/// End-to-end wire for #1391: `TaskTool::call(start)` -> spawned child engine
/// -> `ToolContext` observed by a child tool must carry the originating URN.
#[tokio::test]
async fn task_tool_start_propagates_caller_urn_to_spawned_child_context() {
    use crate::tools::builtins::task_tool::TaskTool;
    use crate::tools::registry::ToolRegistry;
    use crate::tools::trait_def::{ProgressSender, Tool, ToolContext};

    struct NoopProgress;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProgress {
        async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
    }

    let base_url = spawn_probe_sse_server();
    let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: Some(base_url),
        api_path: Some(String::new()),
    }));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let registry = ToolRegistry::new(vec![Arc::new(CallerCapturingTool {
        seen: Arc::clone(&seen),
    })]);
    let manager = Arc::new(TaskManager::with_registry(
        api_client,
        registry,
        crate::engine::kit::HeadlessEngineKit::for_test(),
    ));
    let tool = TaskTool::new(Arc::clone(&manager));

    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolContext {
        cwd: dir.path().to_path_buf(),
        model: "claude-sonnet-4-20250514".to_string(),
        ..ToolContext::default()
    }
    .with_caller(Some("urn:kervan:node:caller-e2e".to_string()));
    let result = tool
        .call(
            serde_json::json!({
                "operation": "start",
                "description": "caller urn probe",
                "prompt": "call Probe"
            }),
            &ctx,
            &NoopProgress,
        )
        .await
        .unwrap();
    assert_eq!(result.data["started"], true);
    let task_id = result.data["task_id"].as_str().unwrap().to_string();

    for _ in 0..300 {
        if !seen.lock().unwrap().is_empty()
            || matches!(
                manager.get_task_status(&task_id).await.map(|t| t.status),
                Some(BgTaskStatus::Failed(_))
            )
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![Some("urn:kervan:node:caller-e2e".to_string())],
        "spawned child tool must observe the originating caller URN"
    );
}
