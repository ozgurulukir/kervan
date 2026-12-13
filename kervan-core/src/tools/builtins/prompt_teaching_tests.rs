//! Tool-prompt teaching ratchet (#1103, AGENTS.md §3B): the orchestrator
//! prompts must teach their latency/caps/failure envelope, and the
//! numbers they cite are derived from the constants that enforce them —
//! changing `FOLLOWUP_SNIPPET_CHARS` or the wake default rate limit
//! without updating the teaching fails here, in the same commit.

use std::sync::Arc;

use super::cron_tool::CronTool;
use super::task_tool::TaskTool;
use super::team_tool::TeamTool;
use super::todo_write_tool::TodoWriteTool;
use super::wake_tool::WakeTool;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::config::WakeConfig;
use crate::engine::cron::CronManager;
use crate::engine::kit::HeadlessEngineKit;
use crate::engine::task_manager::TaskManager;
use crate::engine::wake::{WakeManager, FOLLOWUP_SNIPPET_CHARS, HISTORY_RESULT_SNIPPET_CHARS};
use crate::tools::registry::ToolRegistry;
use crate::tools::trait_def::Tool;

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        max_retries: None,
        api_path: None,
    }))
}

#[test]
fn task_prompt_teaches_snippet_cap_chain_and_max_rounds() {
    let mgr = Arc::new(TaskManager::with_registry(
        make_api_client(),
        ToolRegistry::new(vec![]),
        HeadlessEngineKit::for_test(),
    ));
    let prompt = TaskTool::new(mgr).prompt();
    // The cap is cited from the enforcing constant, not a copied literal.
    assert!(
        prompt.contains(&format!("first {FOLLOWUP_SNIPPET_CHARS} characters")),
        "Task prompt must teach the {FOLLOWUP_SNIPPET_CHARS}-char follow-up snippet cap: {prompt}"
    );
    assert!(
        prompt.contains("deliverable file"),
        "Task prompt must teach the result-file channel: {prompt}"
    );
    assert!(
        prompt.contains("max-rounds"),
        "Task prompt must teach the max-rounds stop: {prompt}"
    );
    assert!(
        prompt.contains("task.started"),
        "Task prompt must name its feed lifecycle: {prompt}"
    );
}

#[test]
fn wake_prompt_teaches_rate_limit_dedup_and_history_cap() {
    let dir = tempfile::tempdir().unwrap();
    let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
    let prompt = WakeTool::new(wake).prompt();
    let default_interval = WakeConfig::default().default_min_interval_secs;
    assert!(
        prompt.contains(&format!("{default_interval} s default rate limit")),
        "Wake prompt must teach the {default_interval} s default rate limit: {prompt}"
    );
    assert!(
        prompt.contains("min_interval_secs: 0"),
        "Wake prompt must teach that 0 disables the rate limit: {prompt}"
    );
    assert!(
        prompt.contains("dedup"),
        "Wake prompt must teach dedup: {prompt}"
    );
    assert!(
        prompt.contains(&format!(
            "truncate results to {HISTORY_RESULT_SNIPPET_CHARS} chars"
        )),
        "Wake prompt must teach the {HISTORY_RESULT_SNIPPET_CHARS}-char history cap: {prompt}"
    );
    assert!(
        prompt.contains("wake.skipped"),
        "Wake prompt must name the skip feed event: {prompt}"
    );
}

#[test]
fn cron_prompt_teaches_task_chaining() {
    let dir = tempfile::tempdir().unwrap();
    let cron = Arc::new(CronManager::new_with_path(dir.path().join("cron.json")));
    let prompt = CronTool::new(cron).prompt();
    assert!(
        prompt.contains("on_completion"),
        "Cron prompt must teach starting a chained Task: {prompt}"
    );
    assert!(
        prompt.contains("cron.run.start"),
        "Cron prompt must name its feed lifecycle: {prompt}"
    );
    assert!(
        prompt.contains("origin=cron"),
        "Cron prompt must name its telemetry origin: {prompt}"
    );
}

#[test]
fn team_prompt_teaches_verdict_files_and_skipped_terminal() {
    let tool =
        TeamTool::new_with_full_tools(make_api_client(), vec![], HeadlessEngineKit::for_test());
    let prompt = tool.prompt();
    assert!(
        prompt.contains("output_file"),
        "Team prompt must teach the verdict-file convention: {prompt}"
    );
    assert!(
        prompt.contains("Skipped"),
        "Team prompt must teach Skipped: {prompt}"
    );
    assert!(
        prompt.contains("skip_reason"),
        "Team prompt must teach skip_reason metadata: {prompt}"
    );
    assert!(
        prompt.contains("task.skipped"),
        "Team prompt must name the skip feed event: {prompt}"
    );
}

#[test]
fn todo_prompt_teaches_corruption_refusal_and_pagination() {
    let prompt = TodoWriteTool::new().prompt();
    assert!(
        prompt.contains("corrupted"),
        "Todo prompt must teach the corruption refusal: {prompt}"
    );
    assert!(
        prompt.contains("offset 0"),
        "Todo prompt must teach pagination defaults: {prompt}"
    );
    assert!(
        prompt.contains("durable queue state"),
        "Todo prompt must teach its queue-state role: {prompt}"
    );
}
