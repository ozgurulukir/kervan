// Cron scheduler startup (split from startup.rs).
use super::*;

/// Start cron scheduler — runs periodic jobs in background.
/// Each job gets a fresh QueryEngine to execute its prompt,
/// and results are broadcast to all connected clients.
pub(crate) async fn start_cron_scheduler(shared: &SharedState) {
    {
        let cron_manager = Arc::clone(&shared.cron_manager);
        let run_fn = build_headless_runner(
            Arc::clone(&shared.tool_registry),
            Arc::clone(&shared.api_client),
            shared
                .kervan_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .model
                .clone(),
            shared.cli_thinking_config.clone(),
            shared.headless_kit.clone(),
            PathBuf::from(&shared.workspace_cwd),
            "cron",
            CRON_MAX_TURNS,
            CRON_MAX_BUDGET_USD,
        );

        tokio::spawn(async move {
            cron_manager.start_scheduler(run_fn).await;
        });
    }
}
