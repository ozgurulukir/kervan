// Headless runner configuration and build (split from startup.rs).
use super::*;

/// Cron jobs are unattended, so tighter than interactive — but a real
/// scheduled task (triage, merge, report) needs room to read, run tools,
/// and write its result.
pub(crate) const CRON_MAX_TURNS: u32 = 30;
pub(crate) const CRON_MAX_BUDGET_USD: f64 = 1.0;

/// Parameters for one headless engine run, grouped so callers don't thread
/// eleven positional arguments through `headless_runner_config`.
pub(crate) struct HeadlessRunSpec {
    pub(crate) cwd: PathBuf,
    pub(crate) tools: Vec<Arc<dyn tools::Tool>>,
    pub(crate) api_client: Arc<UnifiedClient>,
    pub(crate) model: String,
    pub(crate) thinking_config: ThinkingConfig,
    pub(crate) append_system_prompt: Option<String>,
    pub(crate) session_id: String,
    pub(crate) label: &'static str,
    pub(crate) max_turns: u32,
    pub(crate) max_budget_usd: f64,
}

/// Engine config for one cron/wake run. Extracted from the runner closure
/// so the bridge inheritance is unit-testable (mirrors `task_engine_config`
/// for background tasks): `EngineServices::from_kit` carries the kit's
/// headless permission bridge (#1087) — cron jobs and wake follow-ups
/// resolve the operator's allow rules like team sub-agents and background
/// tasks, and an Ask no rule covers still fails closed immediately (a
/// headless bridge never hangs on a prompt). A `read_only` kit carries no
/// bridge, so the default stays permission-less.
pub(crate) fn headless_runner_config(
    spec: HeadlessRunSpec,
    kit: &engine::kit::HeadlessEngineKit,
) -> QueryEngineConfig {
    QueryEngineConfig {
        cwd: spec.cwd,
        tool_registry: None,
        tools: spec.tools,
        excluded_tools: vec![],
        api_client: spec.api_client,
        model: spec.model,
        thinking_config: spec.thinking_config,
        max_turns: Some(spec.max_turns),
        max_budget_usd: Some(spec.max_budget_usd),
        custom_system_prompt: None,
        append_system_prompt: spec.append_system_prompt,
        session_id: Some(spec.session_id),
        fallback_models: kit.fallback_models.clone(),
        max_retries_per_model: kit.max_retries_per_model,
        context_window: kit.context_window,
        auto_compact_threshold_ratio: kit.auto_compact_threshold_ratio,
        max_tokens: kit.max_tokens,
        micro_compact: kit.micro_compact,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: Some(spec.label.to_string()),
        // The sub-agent label is attribution only; team/task ids are
        // stamped by the team executor and task manager (#382).
        team_id: None,
        task_id: None,
        session_memory: None,
        services: EngineServices::from_kit(kit),
        api_timeout_secs: kit.api_timeout_secs.unwrap_or(0),
    }
}

/// Pure accumulator for one headless run's streamed text and terminal
/// failure, so the cron/wake failure contract is unit-testable without a
/// live QueryEngine.
#[derive(Default)]
struct HeadlessRunOutput {
    text: String,
    error: Option<String>,
}

impl HeadlessRunOutput {
    /// Applies one engine event; returns `true` on a terminal event.
    fn apply(&mut self, event: EngineEvent) -> bool {
        match event {
            EngineEvent::AssistantChunk { content, .. } => self.text.push_str(&content),
            EngineEvent::Result(qr) => {
                if let Some(text) = qr.text {
                    if !text.is_empty() && self.text.is_empty() {
                        self.text = text;
                    }
                }
                // Terminal Result can now carry the failure (status Error with
                // a structured error) — a failed run must not broadcast
                // "(no output)" as if it succeeded.
                if qr.status == QueryStatus::Error {
                    self.error = Some(match qr.error {
                        Some(err) => format!("{}: {}", err.code, err.message),
                        None => "query_error: engine reported failure".to_string(),
                    });
                }
                return true;
            }
            EngineEvent::Error(err) => {
                self.error = Some(format!("{}: {}", err.code, err.message));
                return true;
            }
            _ => {}
        }
        false
    }

    /// Finalizes the text returned to cron/wake. `engine::cron` classifies
    /// failures via `result_text.starts_with("(failed:")`, so an error after
    /// partial streamed output must be surfaced as a PREFIX, never a suffix.
    fn finish(self) -> String {
        match (self.error, self.text.is_empty()) {
            (Some(msg), false) => format!("(failed: {msg})\n{}", self.text),
            (Some(msg), true) => format!("(failed: {msg})"),
            (None, false) => self.text,
            (None, true) => "(no output)".to_string(),
        }
    }
}

/// Fresh-session runner shared by the cron scheduler and the wake system:
/// every invocation builds a brand-new headless QueryEngine (snapshotting
/// the live tool registry, resolving permissions through the kit's
/// headless bridge) and returns a handle to its final text. `label`
/// prefixes the session id and tags the engine (e.g. "cron", "wake") so
/// sessions stay attributable.
pub(crate) fn build_headless_runner(
    registry: tools::registry::ToolRegistryHandle,
    api_client: Arc<UnifiedClient>,
    model: String,
    thinking_config: ThinkingConfig,
    kit: engine::kit::HeadlessEngineKit,
    default_cwd: PathBuf,
    label: &'static str,
    max_turns: u32,
    max_budget_usd: f64,
) -> Arc<dyn Fn(String, Option<String>) -> tokio::task::JoinHandle<String> + Send + Sync> {
    Arc::new(move |prompt: String, cwd: Option<String>| {
        let tools = registry.snapshot();
        let api_client = Arc::clone(&api_client);
        let model = model.clone();
        let thinking_config = thinking_config.clone();
        let append_prompt = kit.append_system_prompt.clone();
        let headless_kit = kit.clone();
        let default_cwd = default_cwd.clone();

        let job_session_id = format!("{label}-{}", &uuid::Uuid::new_v4().to_string()[..8]);

        tokio::spawn(async move {
            // #573 finding 6: unattended jobs must run in the operator's
            // configured workspace, not $HOME or /tmp.
            let cwd_path = cwd
                .map(PathBuf::from)
                .unwrap_or_else(|| default_cwd.clone());

            let mut engine = QueryEngine::new(headless_runner_config(
                HeadlessRunSpec {
                    cwd: cwd_path,
                    tools,
                    api_client,
                    model,
                    thinking_config,
                    append_system_prompt: append_prompt,
                    session_id: job_session_id,
                    label,
                    max_turns,
                    max_budget_usd,
                },
                &headless_kit,
            ));

            let mut rx = engine.submit_message(prompt).await;
            let mut output = HeadlessRunOutput::default();
            while let Some(event) = rx.recv().await {
                if output.apply(event) {
                    break;
                }
            }
            output.finish()
        })
    })
}

#[cfg(test)]
#[path = "headless_tests.rs"]
mod tests;
