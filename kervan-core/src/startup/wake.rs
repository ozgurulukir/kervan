// Wake system startup (split from startup.rs).
use super::*;

/// Start the event-driven wake system: install the fresh-session runner on
/// the wake manager, bridge the daemon event sources that cannot publish
/// for themselves (cron finishes, fleet catalog artifacts) into it, and —
/// when `wake.webhook_bind` is configured — open the authenticated webhook
/// listener. Task and team completion paths publish their own events; all
/// wakes run through the guardrails and broadcast results to clients.
pub(crate) fn start_wake_system(shared: &SharedState) {
    let (wake_enabled, model, max_turns, max_cost_usd) = {
        let cfg = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner());
        (
            cfg.wake.enabled,
            cfg.model.clone(),
            cfg.wake.max_turns.max(1),
            cfg.wake.max_cost_usd.max(0.0),
        )
    };
    if !wake_enabled {
        kervan_core::log_lifecycle!(info, "Wake: disabled by config (wake.enabled = false)");
        return;
    }
    let wake = Arc::clone(&shared.wake_manager);

    let run_fn = build_headless_runner(
        Arc::clone(&shared.tool_registry),
        Arc::clone(&shared.api_client),
        model,
        shared.cli_thinking_config.clone(),
        shared.headless_kit.clone(),
        PathBuf::from(&shared.workspace_cwd),
        "wake",
        // A zero turn budget or negative cost ceiling would silently disable
        // every wake session; clamp to usable floors like the manager knobs.
        max_turns,
        max_cost_usd,
    );
    wake.set_runner(run_fn);

    // Bridge: cron job finishes → cron.job_finished events. Cron results
    // already broadcast to clients; this mirrors them onto the wake bus so
    // subscriptions can chain ("when the nightly sweep ends, triage it").
    {
        let wake = Arc::clone(&wake);
        let mut cron_rx = shared.cron_manager.subscribe();
        tokio::spawn(async move {
            loop {
                match cron_rx.recv().await {
                    Ok(result) => {
                        let summary: String = result
                            .text
                            .replace(['\n', '\r'], " ")
                            .chars()
                            .take(200)
                            .collect();
                        Arc::clone(&wake)
                            .publish(engine::wake::WakeEvent {
                                kind: "cron.job_finished".to_string(),
                                source: result.job_name.clone(),
                                summary: format!("cron job '{}': {}", result.job_name, summary),
                                payload: serde_json::json!({
                                    "job_id": result.job_id,
                                    "job_name": result.job_name,
                                    "text": result.text,
                                }),
                            })
                            .await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        kervan_core::log_lifecycle!(warn, "Wake: cron bridge lagged by {n} events");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Bridge: fleet catalog registrations/updates → artifact events
    // (artifact category only; skills and prompts stay out of the wake bus).
    {
        let wake = Arc::clone(&wake);
        let mut fleet_rx = shared.fleet_event_bus.subscribe();
        tokio::spawn(async move {
            loop {
                match fleet_rx.recv().await {
                    Ok(envelope) => {
                        let (kind, urn, path) = match &envelope.event {
                            engine::catalog::CatalogEvent::EntryRegistered {
                                urn,
                                path,
                                category,
                                ..
                            } if *category == engine::catalog::IndexCategory::Artifact => {
                                ("artifact.created", urn, path)
                            }
                            engine::catalog::CatalogEvent::EntryUpdated {
                                urn,
                                path,
                                category,
                            } if *category == engine::catalog::IndexCategory::Artifact => {
                                ("artifact.updated", urn, path)
                            }
                            _ => continue,
                        };
                        Arc::clone(&wake)
                            .publish(engine::wake::WakeEvent {
                                kind: kind.to_string(),
                                source: envelope.source_project.clone(),
                                summary: format!("{urn} ({})", envelope.source_project),
                                payload: serde_json::json!({
                                    "urn": urn,
                                    "path": path,
                                    "source_project": envelope.source_project,
                                }),
                            })
                            .await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "Wake: fleet bridge lagged by {n} events"
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    // Optional webhook listener (opt-in via wake.webhook_bind; the bearer
    // token is read from the environment only, never from config files).
    if let Some(bind) = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .wake
        .webhook_bind
        .clone()
    {
        match bind.parse::<std::net::SocketAddr>() {
            Ok(addr) => {
                let token = std::env::var(engine::wake_webhook::WEBHOOK_TOKEN_ENV).ok();
                let wake = Arc::clone(&wake);
                tokio::spawn(async move {
                    if let Err(error) =
                        engine::wake_webhook::start_webhook_listener(addr, token, wake).await
                    {
                        kervan_core::log_lifecycle!(
                            warn,
                            "Wake: webhook listener on {addr} failed: {error}"
                        );
                    }
                });
            }
            Err(error) => {
                kervan_core::log_lifecycle!(
                    warn,
                    "Wake: invalid wake.webhook_bind '{bind}': {error}"
                );
            }
        }
    }

    kervan_core::log_lifecycle!(info, "Wake: event-driven wake system started");
}
