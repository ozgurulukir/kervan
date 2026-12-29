use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, RwLock};

use crate::api::unified::UnifiedClient;
use crate::engine::query_engine::{
    EngineEvent, EngineServices, QueryEngine, QueryEngineConfig, ThinkingConfig,
};
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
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

/// Child toolbelt for one background-task run.
///
/// Background children run outside team budget, policy and abort control, so
/// they get the same canonical exclusions as team sub-agents (#1391):
/// orchestration tools (`TeamTool`, `AgentTool`, `ToolSearchTool`, `TaskTool`),
/// mutating memory tools (`MemoryTool`, `Evolve`), and persistent-session
/// schedulers (`CronTool`, `WakeTool`). Completion hooks still work: they run
/// in a fresh wake session via [`TaskManager::notify_wake`], not in the child.
fn background_child_tools(tools: &crate::tools::registry::ToolSource) -> Vec<Arc<dyn Tool>> {
    tools.resolve_without(crate::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS)
}

/// Build the engine config for one background-task run.
///
/// Extracted from the spawn closure so the attribution stamp (#382) and
/// caller-origin propagation (#1391) are testable without running a query.
fn task_engine_config(
    task_id: &str,
    kit: &crate::engine::kit::HeadlessEngineKit,
    tools: Vec<Arc<dyn Tool>>,
    api_client: Arc<UnifiedClient>,
    model: String,
    cwd: std::path::PathBuf,
    caller_node_urn: Option<String>,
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
        services: EngineServices {
            caller_node_urn,
            ..EngineServices::from_kit(kit)
        },
        api_timeout_secs: kit.api_timeout_secs.unwrap_or(0),
    }
}

/// Seconds elapsed since a task's `created_at`, clamped at zero; `None`
/// for an unparseable timestamp (the probe then reports no age for it).
fn elapsed_since_created(created_at: &str, now: chrono::DateTime<chrono::Utc>) -> Option<u64> {
    let parsed = chrono::DateTime::parse_from_rfc3339(created_at).ok()?;
    let elapsed = now
        .signed_duration_since(parsed.with_timezone(&chrono::Utc))
        .to_std()
        .unwrap_or_default();
    Some(elapsed.as_secs())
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
        self.create_task_with_hook(description, prompt, cwd, model, None, None)
            .await
    }

    /// [`TaskManager::create_task`] with a completion hook — a wake
    /// subscription name or an inline follow-up prompt — and an optional
    /// originating mesh caller URN stamped onto the child's tool context.
    pub async fn create_task_with_hook(
        &self,
        description: String,
        prompt: String,
        cwd: std::path::PathBuf,
        model: String,
        on_completion: Option<String>,
        caller_node_urn: Option<String>,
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

        // Feed lifecycle (#1104): background-task start reaches the
        // operator timeline, not only the wake bus at terminal.
        emit_global(
            FeedEvent::new(EventKind::TaskStarted)
                .agent(task_id.clone())
                .correlation_id(task_id.clone())
                .reason(description.chars().take(120).collect::<String>()),
        );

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
        let tools = background_child_tools(&self.tools);
        let tid = task_id.clone();
        let mut kit = self.kit.clone();
        kit.task_manager = None;

        tokio::spawn(async move {
            // The inline completion hook runs its follow-up in the same
            // workspace as the task it shadows.
            let task_cwd = cwd.to_string_lossy().to_string();
            let config =
                task_engine_config(&tid, &kit, tools, api_client, model, cwd, caller_node_urn);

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
                // Feed terminal (#1104): emitted unconditionally — the
                // wake publish below is skipped when no wake manager is
                // wired, but the timeline must still see the outcome.
                // `ok` mirrors the team executor's task.completed.
                emit_global(
                    FeedEvent::new(EventKind::TaskCompleted)
                        .agent(tid.clone())
                        .correlation_id(tid.clone())
                        .extra(
                            "ok",
                            serde_json::json!(matches!(status, BgTaskStatus::Completed)),
                        ),
                );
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

    /// Cheap health probe (#1105): running-task count and the age of the
    /// oldest running task. One read-lock pass over metadata only.
    pub async fn running_health(&self) -> (usize, Option<u64>) {
        let now = chrono::Utc::now();
        let mut running = 0usize;
        let mut oldest: Option<u64> = None;
        for task in self.tasks.read().await.values() {
            if task.status != BgTaskStatus::Running {
                continue;
            }
            running += 1;
            if let Some(age) = elapsed_since_created(&task.created_at, now) {
                oldest = Some(oldest.map_or(age, |current: u64| current.max(age)));
            }
        }
        (running, oldest)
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
            drop(tasks);
            // Feed terminal for the operator-abort path (#1104): the
            // runner's own terminal computation skips already-Aborted
            // tasks, so this is the only feed record an abort gets.
            emit_global(
                FeedEvent::new(EventKind::TaskCompleted)
                    .agent(task_id.to_string())
                    .correlation_id(task_id.to_string())
                    .reason("aborted")
                    .extra("ok", serde_json::json!(false)),
            );
            return true;
        }
        drop(tasks);

        sent
    }
}

#[cfg(test)]
#[path = "task_manager_tests.rs"]
mod tests;
