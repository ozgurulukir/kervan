// Team spawn RPC handler (split from team.rs).
use super::*;

pub(crate) async fn scm_team_spawn(
    shared: &SharedState,
    work_cwd: &PathBuf,
    writer: WriterRef<'_>,
    id: RequestId,
    count: Option<usize>,
    mode: String,
    task: String,
    policy: Option<serde_json::Value>,
    project: Option<String>,
) -> ScmFlow {
    use engine::team::{TeamConfig, TeamExecutor, TeamMode as EngineTeamMode, TeamPolicy};
    use std::str::FromStr;

    // Parse mode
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

    // Parse policy if provided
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

    let (target_cwd, custom_memory_store) =
        match resolve_spawn_project(shared, project.as_deref(), work_cwd).await {
            Ok(resolved) => resolved,
            Err(err_msg) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_error(Some(id), JSONRPC_APP_ERROR, err_msg)
                        .await,
                );
                return ScmFlow::Continue;
            }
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

    // Create team config
    let config = TeamConfig {
        mode: team_mode.clone(),
        policy: team_policy,
        cwd: Some(target_cwd.to_string_lossy().to_string()),
        model: Some(shared.state_manager.get().model.clone()),
        ..Default::default()
    };

    let mut team_kit = shared.headless_kit.clone();
    if let Some(store) = custom_memory_store {
        team_kit.memory_store = Some(store);
    }

    // Create the executor and team
    let executor = TeamExecutor::with_registry(
        Arc::clone(&shared.api_client),
        Arc::clone(&shared.tool_registry),
        target_cwd,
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
    );

    match executor.create_team(task.clone(), config).await {
        Ok(mut team) => {
            // For parallel mode, create the specified number of agents
            if team_mode == EngineTeamMode::Parallel {
                if let Err(e) = executor
                    .add_parallel_agents(&mut team, count.unwrap_or(1), &task)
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

            let team_id = team.id.clone();
            let team_json = serde_json::to_value(&team).unwrap_or_default();

            // Store the team
            shared.team_executor.store_team(team).await;

            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "team": team_json,
                            "message": "Team created successfully"
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_APP_ERROR, e.message)
                    .await,
            );
        }
    }
    ScmFlow::Continue
}
