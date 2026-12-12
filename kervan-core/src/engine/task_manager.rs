use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, RwLock};

use crate::api::unified::UnifiedClient;
use crate::engine::query_engine::{
    EngineEvent, EngineServices, QueryEngine, QueryEngineConfig, ThinkingConfig,
};
use crate::tools::trait_def::Tool;

/// Status of a background task.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum BgTaskStatus {
    Running,
    Completed,
    Failed(String),
    Aborted,
}

/// A background task that runs an independent QueryEngine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackgroundTask {
    pub id: String,
    pub description: String,
    pub status: BgTaskStatus,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub result: Option<String>,
    /// Optional completion hook: an existing wake subscription name (exact,
    /// case-insensitive) that is triggered on terminal status, or any other
    /// text, which is run as a follow-up prompt in a fresh session.
    #[serde(default)]
    pub on_completion: Option<String>,
}

impl BackgroundTask {
    /// Copy of the task for list projections: the full result text is
    /// stripped (status and metadata stay) so `taskList` responses never
    /// carry every terminal task's entire assistant output (#424). The
    /// complete text stays retrievable through the status path
    /// (`TaskManager::get_task_status`, TaskTool `status`).
    fn without_result(mut self) -> Self {
        self.result = None;
        self
    }
}

/// Terminal tasks (`Completed` / `Failed` / `Aborted`) kept in the registry;
/// the oldest by completion time are evicted past this cap so a long-lived
/// daemon does not accumulate full result texts forever (#424). Running
/// tasks are never evicted.
const MAX_TERMINAL_TASKS: usize = 20;

/// Whether a task has reached a terminal status.
fn is_terminal(status: &BgTaskStatus) -> bool {
    !matches!(status, BgTaskStatus::Running)
}

/// Evict the oldest terminal tasks beyond [`MAX_TERMINAL_TASKS`].
///
/// Caller holds the tasks write lock. Ordering uses `completed_at`, which is
/// always written as `Utc::now().to_rfc3339()`, so lexicographic order is
/// chronological.
fn evict_terminal_tasks(tasks: &mut HashMap<String, BackgroundTask>) {
    let mut terminal: Vec<&BackgroundTask> =
        tasks.values().filter(|t| is_terminal(&t.status)).collect();
    if terminal.len() <= MAX_TERMINAL_TASKS {
        return;
    }
    terminal.sort_unstable_by_key(|t| t.completed_at.clone());
    let excess = terminal.len() - MAX_TERMINAL_TASKS;
    let evict: Vec<String> = terminal[..excess].iter().map(|t| t.id.clone()).collect();
    tasks.retain(|id, _| !evict.iter().any(|stale| stale == id));
}

/// Manages background tasks with independent QueryEngine instances.
pub struct TaskManager {
    tasks: Arc<RwLock<HashMap<String, BackgroundTask>>>,
    abort_handles: Arc<RwLock<HashMap<String, watch::Sender<bool>>>>,
    api_client: Arc<UnifiedClient>,
    tools: crate::tools::registry::ToolSource,
    /// Shared engine resources (prompt, fallback chain, telemetry,
    /// evolution, memory, caches, tool health) — same capabilities as the
    /// interactive engine.
    kit: crate::engine::kit::HeadlessEngineKit,
    /// Wake manager for event-driven wake-ups: terminal task statuses are
    /// published as `task.completed` events and completion hooks spawn
    /// follow-up sessions through it.
    wake: Option<Arc<crate::engine::wake::WakeManager>>,
}

/// Build the engine config for one background-task run.
///
/// Extracted from the spawn closure so the attribution stamp (#382) is
/// testable without running a query.
fn task_engine_config(
    task_id: &str,
    kit: &crate::engine::kit::HeadlessEngineKit,
    tools: Vec<Arc<dyn Tool>>,
    api_client: Arc<UnifiedClient>,
    model: String,
    cwd: std::path::PathBuf,
) -> QueryEngineConfig {
    QueryEngineConfig {
        cwd,
        tool_registry: None,
        tools,
        excluded_tools: vec![],
        api_client,
        model,
        thinking_config: ThinkingConfig::Disabled,
        // Same per-agent turn budget as team sub-agents: recon +
        // edit + verify needs dozens of rounds, not a handful. No
        // dollar cap by default — spend is bounded by the turn
        // limit alone unless max_budget_usd is configured on the
        // daemon.
        max_turns: Some(crate::engine::team::policy::default_max_turns()),
        max_budget_usd: kit.max_budget_usd,
        custom_system_prompt: Some(
            "You are a background task agent. Complete the given task efficiently.".to_string(),
        ),
        append_system_prompt: kit.append_system_prompt.clone(),
        session_id: None,
        fallback_models: kit.fallback_models.clone(),
        max_retries_per_model: kit.max_retries_per_model,
        context_window: kit.context_window,
        auto_compact_threshold_ratio: kit.auto_compact_threshold_ratio,
        max_tokens: kit.max_tokens,
        micro_compact: kit.micro_compact,
        max_tokens_budget: None,
        parent_turn_id: None,
        // #382: the trajectory recorded for this run is attributable to
        // the background task that spawned it.
        agent_label: Some(format!("background-task:{task_id}")),
        team_id: None,
        task_id: Some(task_id.to_string()),
        session_memory: None,
        // from_kit carries the kit's headless permission bridge: with
        // `teams.tool_permissions = inherit` the daemon's bridge shares the
        // live rule context, so the operator's allow rules apply to
        // background tasks exactly as they do to team sub-agents (#1087).
        // An Ask the rules cannot resolve still fails closed immediately —
        // a headless bridge never parks on an interactive prompt.
        services: EngineServices::from_kit(kit),
        api_timeout_secs: kit.api_timeout_secs.unwrap_or(0),
    }
}

impl TaskManager {
    /// Create a new TaskManager.
    pub fn new(
        api_client: Arc<UnifiedClient>,
        tools: Vec<Arc<dyn Tool>>,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            tasks: Arc::new(RwLock::new(HashMap::new())),
            abort_handles: Arc::new(RwLock::new(HashMap::new())),
            api_client,
            tools: crate::tools::registry::ToolSource::Static(tools),
            kit,
            wake: None,
        }
    }

    /// Live-catalog variant: each spawned task snapshots the registry.
    pub fn with_registry(
        api_client: Arc<UnifiedClient>,
        registry: crate::tools::registry::ToolRegistryHandle,
        kit: crate::engine::kit::HeadlessEngineKit,
    ) -> Self {
        Self {
            tasks: Arc::new(RwLock::new(HashMap::new())),
            abort_handles: Arc::new(RwLock::new(HashMap::new())),
            api_client,
            tools: crate::tools::registry::ToolSource::Registry(registry),
            kit,
            wake: None,
        }
    }

    /// Attach the wake manager (called once at daemon startup).
    pub fn with_wake(mut self, wake: Option<Arc<crate::engine::wake::WakeManager>>) -> Self {
        self.wake = wake;
        self
    }

    /// Create and spawn a background task. Returns the task ID.
    pub async fn create_task(
        &self,
        description: String,
        prompt: String,
        cwd: std::path::PathBuf,
        model: String,
    ) -> String {
        self.create_task_with_hook(description, prompt, cwd, model, None)
            .await
    }

    /// [`TaskManager::create_task`] with a completion hook — a wake
    /// subscription name or an inline follow-up prompt.
    pub async fn create_task_with_hook(
        &self,
        description: String,
        prompt: String,
        cwd: std::path::PathBuf,
        model: String,
        on_completion: Option<String>,
    ) -> String {
        let task_id = uuid::Uuid::new_v4().to_string()[..8].to_string();
        let now = chrono::Utc::now().to_rfc3339();

        let task = BackgroundTask {
            id: task_id.clone(),
            description: description.clone(),
            status: BgTaskStatus::Running,
            created_at: now,
            completed_at: None,
            result: None,
            on_completion: on_completion.clone(),
        };

        // Store the task
        self.tasks.write().await.insert(task_id.clone(), task);

        // Create abort channel for this task — the receiver stays in the
        // spawned task and REALLY stops the engine (mirrors the team
        // executor's per-agent abort wiring).
        let (abort_tx, abort_rx) = watch::channel(false);
        self.abort_handles
            .write()
            .await
            .insert(task_id.clone(), abort_tx);

        // Clone what we need for the spawned task
        let tasks = Arc::clone(&self.tasks);
        let abort_handles = Arc::clone(&self.abort_handles);
        let api_client = Arc::clone(&self.api_client);
        let wake = self.wake.clone();
        // Anti-forkbomb safety: exclude TaskTool from spawned background child engines
        let tools = self.tools.resolve_without(&["TaskTool"]);
        let tid = task_id.clone();
        let mut kit = self.kit.clone();
        kit.task_manager = None;

        tokio::spawn(async move {
            // The inline completion hook runs its follow-up in the same
            // workspace as the task it shadows.
            let task_cwd = cwd.to_string_lossy().to_string();
            let config = task_engine_config(&tid, &kit, tools, api_client, model, cwd);

            let mut engine = QueryEngine::new(config);
            let mut rx = engine.submit_message(prompt).await;

            // stop_task fires the external channel; mirror the interactive
            // abort semantics by translating it into engine.abort() and
            // letting the loop deliver its own Result(Aborted) event. A stop
            // that raced in during submit_message is caught by the first
            // wait_for_abort (it returns immediately when already true) —
            // the engine's internal reset cannot clear our channel.
            let mut aborting = false;

            let mut final_text = String::new();
            let mut error_msg: Option<String> = None;

            loop {
                if aborting {
                    engine.abort();
                }
                tokio::select! {
                    event = rx.recv() => {
                        let Some(event) = event else {
                            break; // channel closed — engine finished without a terminal event
                        };
                        match event {
                            EngineEvent::AssistantChunk { content, .. } => {
                                final_text.push_str(&content);
                            }
                            EngineEvent::Result(result) => {
                                if let Some(text) = result.text {
                                    final_text = text;
                                }
                                break;
                            }
                            EngineEvent::Error(err) => {
                                error_msg = Some(err.message);
                                break;
                            }
                            _ => {}
                        }
                    }
                    _ = crate::engine::wait_for_abort(abort_rx.clone()), if !aborting => {
                        aborting = true;
                    }
                }
            }

            // Update task status
            let now = chrono::Utc::now().to_rfc3339();
            let terminal = {
                let mut tasks_guard = tasks.write().await;
                let terminal = if let Some(task) = tasks_guard.get_mut(&tid) {
                    if task.status == BgTaskStatus::Aborted {
                        // Already aborted, don't overwrite
                        None
                    } else if let Some(err) = error_msg {
                        task.status = BgTaskStatus::Failed(err);
                        task.completed_at = Some(now);
                        Some(task.status.clone())
                    } else {
                        task.status = BgTaskStatus::Completed;
                        task.result = Some(final_text.clone());
                        task.completed_at = Some(now);
                        Some(task.status.clone())
                    }
                } else {
                    None
                };
                // #424: cap the registry — terminal tasks (with their full
                // result texts) are evicted oldest-first past the cap.
                evict_terminal_tasks(&mut tasks_guard);
                terminal
            };

            // Event-driven wake: notify pattern subscribers and run the
            // completion hook (subscription name or inline follow-up).
            if let Some(status) = terminal {
                Self::notify_wake(
                    wake.as_ref(),
                    &tid,
                    &description,
                    &status,
                    &final_text,
                    on_completion.as_deref(),
                    Some(&task_cwd),
                )
                .await;
            }

            // Clean up abort handle
            abort_handles.write().await.remove(&tid);
        });

        task_id
    }

    /// Publish `task.completed` to pattern subscribers and honor the
    /// completion hook. A hook that names an existing subscription targets
    /// ONLY that subscription (no double-fire); any other text runs as an
    /// inline follow-up prompt seeded with the task output.
    async fn notify_wake(
        wake: Option<&Arc<crate::engine::wake::WakeManager>>,
        task_id: &str,
        description: &str,
        status: &BgTaskStatus,
        result_text: &str,
        on_completion: Option<&str>,
        task_cwd: Option<&str>,
    ) {
        let Some(wake) = wake else {
            return;
        };
        if matches!(status, BgTaskStatus::Aborted) {
            return;
        }
        let status_line = match status {
            BgTaskStatus::Completed => "completed".to_string(),
            BgTaskStatus::Failed(err) => format!("failed: {err}"),
            BgTaskStatus::Aborted => "aborted".to_string(),
            BgTaskStatus::Running => "running".to_string(),
        };
        let result_snippet = crate::engine::wake_terminal::cap_snippet(result_text);
        let event = crate::engine::wake::WakeEvent {
            kind: "task.completed".to_string(),
            source: description.to_string(),
            summary: format!("{description}: {status_line}"),
            payload: serde_json::json!({
                "task_id": task_id,
                "description": description,
                "status": status,
                "result": result_snippet,
            }),
        };

        let hook = on_completion.map(str::trim).filter(|h| !h.is_empty());
        let follow_up = hook.map(|hook| {
            format!(
                "{}\n\n---\nBackground task \"{}\" ({}) finished with status: {}.\n\nTask output:\n{}",
                hook, description, task_id, status_line, result_snippet
            )
        });
        Arc::clone(wake)
            .publish_terminal(
                event,
                hook,
                follow_up,
                description.to_string(),
                task_cwd.map(str::to_string),
            )
            .await;
    }

    /// List all tasks.
    pub async fn list_tasks(&self) -> Vec<BackgroundTask> {
        self.tasks.read().await.values().cloned().collect()
    }

    /// List all tasks with the full result text stripped.
    ///
    /// The list projection keeps status and metadata but drops `result`
    /// (#424) so one IPC response never carries every terminal task's
    /// entire assistant output. The complete text stays retrievable via
    /// [`TaskManager::get_task_status`].
    pub async fn list_tasks_summary(&self) -> Vec<BackgroundTask> {
        self.tasks
            .read()
            .await
            .values()
            .map(|t| t.clone().without_result())
            .collect()
    }

    /// Get the status of a specific task.
    pub async fn get_task_status(&self, task_id: &str) -> Option<BackgroundTask> {
        self.tasks.read().await.get(task_id).cloned()
    }

    /// Stop a running task by sending an abort signal.
    ///
    /// The spawned engine observes the signal and shuts itself down (its
    /// loop emits the aborted `Result`), so this returns as soon as the
    /// signal is delivered — `false` means the task was not running anymore
    /// (already finished, or the id is unknown). Status is flipped to
    /// `Aborted` here so an immediate `taskStatus` reflects the stop even
    /// before the engine's finalizer runs.
    pub async fn stop_task(&self, task_id: &str) -> bool {
        // Send abort signal
        let sent = if let Some(tx) = self.abort_handles.read().await.get(task_id) {
            tx.send(true).is_ok()
        } else {
            false
        };

        // Update task status to Aborted
        let mut tasks = self.tasks.write().await;
        let aborted = match tasks.get_mut(task_id) {
            Some(task) if task.status == BgTaskStatus::Running => {
                task.status = BgTaskStatus::Aborted;
                task.completed_at = Some(chrono::Utc::now().to_rfc3339());
                true
            }
            _ => false,
        };
        if aborted {
            // #424: the flip to a terminal status may push the registry past
            // the completed-task cap.
            evict_terminal_tasks(&mut tasks);
            return true;
        }
        drop(tasks);

        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::protocol::ApiClientConfig;

    fn make_api_client() -> Arc<UnifiedClient> {
        Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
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
        let runner: crate::engine::wake::WakeRunner =
            Arc::new(move |_: String, _: Option<String>| {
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
}
