// Team spawn-and-run RPC handler (split from team.rs).
use super::*;

pub(crate) async fn scm_team_spawn_and_run(
    shared: &SharedState,
    work_cwd: &PathBuf,
    writer: WriterRef<'_>,
    id: RequestId,
    count: Option<usize>,
    mode: String,
    task: String,
    policy: Option<serde_json::Value>,
    step_by_step: bool,
    team_override: Option<serde_json::Value>,
    project: Option<String>,
) -> ScmFlow {
    use engine::team::{TeamConfig, TeamExecutor, TeamMode as EngineTeamMode, TeamPolicy};
    use std::str::FromStr;

    let team_mode = match EngineTeamMode::from_str(&mode) {
        Ok(m) => m,
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, e)
                    .await,
            );
            return ScmFlow::Continue;
        }
    };

    let team_policy: Option<TeamPolicy> = match policy {
        Some(p) => match serde_json::from_value(p) {
            Ok(policy) => Some(policy),
            Err(e) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_error(
                            Some(id),
                            JSONRPC_INVALID_PARAMS,
                            format!("Invalid policy: {}", e),
                        )
                        .await,
                );
                return ScmFlow::Continue;
            }
        },
        None => None,
    };

    let (target_cwd, custom_memory_store) = if let Some(ref proj_query) = project {
        let trimmed = proj_query.trim();
        if trimmed.eq_ignore_ascii_case("home") {
            let home_cwd = crate::startup::home_directory();
            let store = Arc::new(crate::engine::memory::MemoryStore::load());
            (home_cwd, Some(store))
        } else {
            let resolved = match shared.project_registry.find_project(trimmed).await {
                Ok(entry) => Ok(PathBuf::from(&entry.cwd)),
                Err(e) => {
                    let p = PathBuf::from(trimmed);
                    if p.is_dir() {
                        Ok(p)
                    } else {
                        Err(e)
                    }
                }
            };
            match resolved {
                Ok(cwd) => {
                    // Project memory when the workspace has `.kervan/`, else the
                    // resolved state root; `no_root()` (inert, seeds nothing) when
                    // neither exists (#669).
                    let store =
                        Arc::new(crate::engine::memory::MemoryStore::load_for_project(&cwd));
                    (cwd, Some(store))
                }
                Err(err_msg) => {
                    let mut conn_guard = writer.lock().await;
                    super::log_send(
                        conn_guard
                            .send_error(
                                Some(id),
                                JSONRPC_APP_ERROR,
                                format!("Cannot resolve target project '{}': {}", trimmed, err_msg),
                            )
                            .await,
                    );
                    return ScmFlow::Continue;
                }
            }
        }
    } else {
        (work_cwd.clone(), None)
    };

    // Workspace trust gate on the spawn target (Phase 2): see
    // `gate_team_spawn_workspace`. Shadow mode proceeds unchanged.
    let team_trust_scope = match gate_team_spawn_workspace(shared, &target_cwd) {
        Ok(scope) => scope,
        Err((message, data)) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error_with_data(Some(id), JSONRPC_APP_ERROR, message, data)
                    .await,
            );
            return ScmFlow::Continue;
        }
    };

    let config = TeamConfig {
        mode: team_mode.clone(),
        policy: team_policy,
        cwd: Some(target_cwd.to_string_lossy().to_string()),
        model: Some(shared.state_manager.get().model.clone()),
        ..Default::default()
    };

    let (event_tx, mut event_rx) = tokio::sync::broadcast::channel(256);
    let checkpoint_gate = engine::team::CheckpointGate::new(step_by_step);
    let (abort_tx, _abort_rx) = tokio::sync::watch::channel(false);

    let mut team_kit = shared.headless_kit.clone();
    if let Some(store) = custom_memory_store {
        team_kit.memory_store = Some(store);
    }

    let executor = TeamExecutor::with_registry(
        Arc::clone(&shared.api_client),
        Arc::clone(&shared.tool_registry),
        target_cwd.clone(),
        shared.state_manager.get().model.clone(),
        team_kit,
    )
    .with_trust_scope(team_trust_scope)
    .with_telemetry_emit(
        shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .teams
            .telemetry_emit,
    )
    .with_max_upstream_chars(
        shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .teams
            .max_upstream_chars,
    )
    .with_default_team_budget_usd(
        shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .teams
            .max_total_budget_usd,
    )
    .with_event_sender(event_tx.clone())
    .with_checkpoint_gate(checkpoint_gate.clone())
    .with_abort_sender(abort_tx.clone())
    // The executor publishes the run itself (running snapshot at start,
    // terminal at end) — one registration path instead of the hand-rolled
    // pre-store + register_active that used to leave a stale `Pending`
    // snapshot behind (#1086).
    .with_shared_manager(Arc::clone(&shared.team_executor));

    let (mut team, is_preconfigured) = match resolve_team_for_run(
        team_override,
        &task,
        team_mode.clone(),
        &target_cwd,
        &executor,
        config,
        writer,
        id.clone(),
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(()) => return ScmFlow::Continue,
    };

    if !is_preconfigured
        && (team_mode == EngineTeamMode::Parallel || team_mode == EngineTeamMode::Sequence)
    {
        let default_count = if team_mode == EngineTeamMode::Sequence {
            2
        } else {
            1
        };
        if let Err(e) = executor
            .add_parallel_agents(&mut team, count.unwrap_or(default_count), &task)
            .await
        {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Failed to add agents: {}", e.message),
                    )
                    .await,
            );
            return ScmFlow::Continue;
        }
    }

    let task_writer = writer.clone();
    let stream_task = tokio::spawn(async move {
        while let Ok(event) = event_rx.recv().await {
            let mut conn_guard = task_writer.lock().await;
            super::log_send(
                kervan_core::ipc::events::send_team_event(&mut conn_guard, &event).await,
            );
        }
    });

    let result = executor.execute(team).await;
    drop(executor);
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), stream_task).await;

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "team_id": result.team.id,
                    "success": result.success,
                    "error": result.error,
                    "duration_ms": result.duration_ms,
                    "status": result.team.status.to_string(),
                    "total_tokens": result.team.total_tokens,
                    "total_cost_usd": result.team.total_cost_usd,
                    "cwd": result.team.cwd,
                    "project": project,
                }),
            )
            .await,
    );
    ScmFlow::Continue
}
