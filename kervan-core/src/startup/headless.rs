// Headless runner configuration and build (split from startup.rs).
use super::*;

/// Cron jobs are unattended, so tighter than interactive — but a real
/// scheduled task (triage, merge, report) needs room to read, run tools,
/// and write its result.
pub(crate) const CRON_MAX_TURNS: u32 = 30;
pub(crate) const CRON_MAX_BUDGET_USD: f64 = 1.0;

/// Engine config for one cron/wake run. Extracted from the runner closure
/// so the bridge inheritance is unit-testable (mirrors `task_engine_config`
/// for background tasks): `EngineServices::from_kit` carries the kit's
/// headless permission bridge (#1087) — cron jobs and wake follow-ups
/// resolve the operator's allow rules like team sub-agents and background
/// tasks, and an Ask no rule covers still fails closed immediately (a
/// headless bridge never hangs on a prompt). A `read_only` kit carries no
/// bridge, so the default stays permission-less.
#[allow(clippy::too_many_arguments)]
pub(crate) fn headless_runner_config(
    cwd: PathBuf,
    tools: Vec<Arc<dyn tools::Tool>>,
    api_client: Arc<UnifiedClient>,
    model: String,
    thinking_config: ThinkingConfig,
    append_system_prompt: Option<String>,
    session_id: String,
    label: &'static str,
    kit: &engine::kit::HeadlessEngineKit,
    max_turns: u32,
    max_budget_usd: f64,
) -> QueryEngineConfig {
    QueryEngineConfig {
        cwd,
        tool_registry: None,
        tools,
        excluded_tools: vec![],
        api_client,
        model,
        thinking_config,
        max_turns: Some(max_turns),
        max_budget_usd: Some(max_budget_usd),
        custom_system_prompt: None,
        append_system_prompt,
        session_id: Some(session_id),
        fallback_models: kit.fallback_models.clone(),
        max_retries_per_model: kit.max_retries_per_model,
        context_window: kit.context_window,
        auto_compact_threshold_ratio: kit.auto_compact_threshold_ratio,
        max_tokens: kit.max_tokens,
        micro_compact: kit.micro_compact,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: Some(label.to_string()),
        // The sub-agent label is attribution only; team/task ids are
        // stamped by the team executor and task manager (#382).
        team_id: None,
        task_id: None,
        session_memory: None,
        services: EngineServices::from_kit(kit),
        api_timeout_secs: kit.api_timeout_secs.unwrap_or(0),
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
                cwd_path,
                tools,
                api_client,
                model,
                thinking_config,
                append_prompt,
                job_session_id,
                label,
                &headless_kit,
                max_turns,
                max_budget_usd,
            ));

            let mut rx = engine.submit_message(prompt).await;
            let mut result = String::new();
            let mut error_msg: Option<String> = None;
            while let Some(event) = rx.recv().await {
                match event {
                    EngineEvent::AssistantChunk { content, .. } => result.push_str(&content),
                    EngineEvent::Result(qr) => {
                        if let Some(text) = qr.text {
                            if !text.is_empty() && result.is_empty() {
                                result = text;
                            }
                        }
                        // Terminal Result can now carry the failure
                        // (status Error with a structured error) — a
                        // failed run must not broadcast "(no output)"
                        // as if it succeeded.
                        if qr.status == QueryStatus::Error {
                            if let Some(err) = &qr.error {
                                error_msg = Some(format!("{}: {}", err.code, err.message));
                            }
                        }
                        break;
                    }
                    EngineEvent::Error(err) => {
                        error_msg = Some(format!("{}: {}", err.code, err.message));
                        break;
                    }
                    _ => {}
                }
            }
            if result.is_empty() {
                result = match error_msg {
                    Some(msg) => format!("(failed: {msg})"),
                    None => "(no output)".to_string(),
                };
            }
            result
        })
    })
}
