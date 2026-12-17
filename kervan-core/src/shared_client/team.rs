use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::JSONRPC_INVALID_PARAMS;
use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::engine;
use kervan_core::ipc::protocol::RequestId;

use super::{ScmFlow, WriterRef};
use crate::SharedState;

/// Per-spawn workspace trust gate (Phase 2). Shadow mode is a no-op; the
/// daemon-internal `home` workspace is exempt because its cwd is substituted
/// by the daemon, so no client path reaches it unevaluated. Enforced+untrusted
/// refuses the spawn with `workspace_untrusted`; enforced+trusted stamps the
/// scope seed onto the team executor's sub-agent bridges.
///
/// SCOPE BOUNDARY (honest limits): this gate covers the LOCAL IPC spawn and
/// run surfaces (teamSpawn / teamSpawnAndRun / teamExecute). Mesh REMOTE
/// dispatch is governed by the tenant boundary only in this phase
/// (`RemoteNodeCapability::allows_project` + worktree containment); the
/// inbound `subagent_task` path bypasses both the spawn gate and
/// `execute_tool_with_permission`, so a trusted read-only scope is NOT
/// enforced there yet — closing that consult is a Phase 3 roadmap item.
pub(super) fn gate_team_spawn_workspace(
    shared: &SharedState,
    target_cwd: &std::path::Path,
) -> Result<engine::trust::TrustScopeStatus, (String, serde_json::Value)> {
    let trust_gate = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .trust_gate
        .clone();
    gate_team_target(&trust_gate, target_cwd, &crate::startup::home_directory())
}

/// The pure decision behind [`gate_team_spawn_workspace`], split out so the
/// gating rules are testable without a live `SharedState`.
fn gate_team_target(
    trust_gate: &engine::trust::TrustGateConfig,
    target_cwd: &std::path::Path,
    home: &std::path::Path,
) -> Result<engine::trust::TrustScopeStatus, (String, serde_json::Value)> {
    if target_cwd == home {
        return Ok(engine::trust::TrustScopeStatus::Unchecked);
    }
    let verdict = crate::trust_gate::gate_client_workspace(trust_gate, target_cwd);
    match verdict.blocked {
        Some(ref message) => Err((
            message.clone(),
            verdict
                .error_data()
                .unwrap_or_else(|| serde_json::json!({})),
        )),
        None => Ok(verdict.scope),
    }
}

pub(super) async fn scm_team_spawn(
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

pub(super) async fn scm_team_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    // Display listing: derives `running` from live handles (stored snapshots
    // can lag) and orders most-recent-first, so a surface that picks the
    // first entry shows the live/newest team, not an arbitrary one (#1086).
    let teams = shared.team_executor.list_teams_with_live_status().await;
    let count = teams.len();
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "teams": teams,
                    "count": count
                }),
            )
            .await,
    );
}

pub(super) async fn scm_team_status(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_team(&team_id).await {
        Some(team) => {
            let summary = team.summary();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team": team,
                            "summary": summary
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team not found: {}", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_results(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_team(&team_id).await {
        Some(team) => {
            let results = team.collect_results();
            let agents: Vec<serde_json::Value> = team
                .agents
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "id": a.id,
                        "status": a.status.to_string(),
                        "result": a.result,
                        "error": a.error,
                        "tokens_used": a.tokens_used,
                        "cost_usd": a.cost_usd,
                    })
                })
                .collect();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "status": team.status.to_string(),
                            "results": results,
                            "agents": agents,
                            "total_tokens": team.total_tokens,
                            "total_cost_usd": team.total_cost_usd,
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team not found: {}", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_abort(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.abort_team(&team_id).await {
        Some(team) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "status": team.status.to_string(),
                            "message": "Team aborted"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team not found: {}", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_execute(
    shared: &SharedState,
    work_cwd: &PathBuf,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_team(&team_id).await {
        Some(team) => {
            // A re-run starts fresh. The shared store now carries the
            // TERMINAL snapshot of the team's last run (#1086); the old
            // pre-store kept the team `Pending` forever, which was exactly
            // the fresh state `teamExecute` (and the executor's
            // Pending-only check) expects. Reset the run state — identity,
            // agents, dependencies, budget, worktree config, and
            // caller-authored metadata stay.
            let mut team = team;
            team.reset_for_rerun();
            // Workspace trust gate on the RUN (Phase 2): a team spawned
            // earlier (or by another surface) is re-evaluated here, so the
            // spawn-time gate cannot be bypassed by running the team later
            // via teamExecute. Shadow mode is a no-op.
            let run_cwd = team
                .cwd
                .as_deref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| work_cwd.clone());
            let team_trust_scope = match gate_team_spawn_workspace(shared, &run_cwd) {
                Ok(scope) => scope,
                Err((message, data)) => {
                    let mut conn_guard = writer.lock().await;
                    super::log_send(
                        conn_guard
                            .send_error_with_data(Some(id), JSONRPC_APP_ERROR, message, data)
                            .await,
                    );
                    return;
                }
            };
            let (event_tx, mut event_rx) = tokio::sync::broadcast::channel(256);
            let checkpoint_gate = engine::team::CheckpointGate::new(false);
            let (abort_tx, _abort_rx) = tokio::sync::watch::channel(false);

            let executor = engine::team::TeamExecutor::with_registry(
                Arc::clone(&shared.api_client),
                Arc::clone(&shared.tool_registry),
                work_cwd.clone(),
                shared.state_manager.get().model.clone(),
                shared.headless_kit.clone(),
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
            .with_event_sender(event_tx)
            .with_checkpoint_gate(checkpoint_gate)
            .with_abort_sender(abort_tx)
            // One registration path: the executor publishes the run to the
            // shared manager (and re-stores the terminal snapshot, which the
            // old manual register left stale) (#1086).
            .with_shared_manager(Arc::clone(&shared.team_executor));

            let task_writer = writer.clone();
            let stream_task = tokio::spawn(async move {
                while let Ok(event) = event_rx.recv().await {
                    let mut conn_guard = task_writer.lock().await;
                    let _ =
                        kervan_core::ipc::events::send_team_event(&mut conn_guard, &event).await;
                }
            });

            // Execute the team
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
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team not found: {}", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_spawn_and_run(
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
    use engine::team::{
        AgentTeam, TeamConfig, TeamExecutor, TeamMode as EngineTeamMode, TeamPolicy,
    };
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

    let (mut team, is_preconfigured) = match team_override {
        Some(team_val) => match serde_json::from_value::<AgentTeam>(team_val) {
            Ok(t) => (t, true),
            Err(e) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_error(
                            Some(id),
                            JSONRPC_INVALID_PARAMS,
                            format!("Invalid team payload: {}", e),
                        )
                        .await,
                );
                return ScmFlow::Continue;
            }
        },
        None => {
            let trimmed = task.trim();
            let mut resolved_dag: Option<AgentTeam> = None;
            if team_mode == EngineTeamMode::Dag {
                let mut candidates = vec![
                    target_cwd.join(trimmed),
                    target_cwd.join(".kervan/fixtures").join(trimmed),
                ];
                // The state root is `$KERVAN_HOME` when set, else
                // `<user home>/.kervan` — one resolution, so an isolated run
                // never falls back to the operator's real `~/.kervan` (#669).
                if let Some(home) = crate::brand::home_opt() {
                    candidates.push(home.join("fixtures").join(trimmed));
                    candidates.push(home.join("templates").join(trimmed));
                }
                // Development repository fallbacks
                candidates.push(target_cwd.join("tests/fixtures").join(trimmed));
                candidates.push(target_cwd.join("kervan-core/tests/fixtures").join(trimmed));
                for c in &candidates {
                    if c.exists() {
                        if let Ok(content) = tokio::fs::read_to_string(c).await {
                            if let Ok(t) = serde_json::from_str::<AgentTeam>(&content) {
                                resolved_dag = Some(t);
                                break;
                            }
                        }
                    }
                }
            }

            if let Some(t) = resolved_dag {
                (t, true)
            } else if team_mode == EngineTeamMode::Dag {
                let mut conn_guard = writer.lock().await;
                super::log_send(conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INVALID_PARAMS,
                        format!(
                            "Cannot resolve DAG workflow '{}'. Provide a valid DAG JSON file path or ensure it is installed in ~/.kervan/fixtures/.",
                            trimmed
                        ),
                    )
                    .await);
                return ScmFlow::Continue;
            } else {
                match executor.create_team(task.clone(), config).await {
                    Ok(t) => (t, false),
                    Err(e) => {
                        let mut conn_guard = writer.lock().await;
                        super::log_send(
                            conn_guard
                                .send_error(Some(id), JSONRPC_APP_ERROR, e.message)
                                .await,
                        );
                        return ScmFlow::Continue;
                    }
                }
            }
        }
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

pub(super) async fn scm_team_pause(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_active(&team_id).await {
        Some(handle) => {
            handle.checkpoint_gate.request_pause();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "paused": true,
                            "message": "Pause requested for next checkpoint"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_resume(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
    injected_state: Option<std::collections::HashMap<String, serde_json::Value>>,
) {
    match shared.team_executor.get_active(&team_id).await {
        Some(handle) => {
            if let Some(state) = injected_state {
                handle.checkpoint_gate.inject_states(state).await;
            }
            handle.checkpoint_gate.resume();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "resumed": true,
                            "message": "Team resumed"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_inject_state(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
    state: std::collections::HashMap<String, serde_json::Value>,
) {
    match shared.team_executor.get_active(&team_id).await {
        Some(handle) => {
            handle.checkpoint_gate.inject_states(state).await;
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "injected": true,
                            "message": "State injected"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_team_subscribe(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.subscribe(&team_id).await {
        Some(mut rx) => {
            let task_writer = writer.clone();
            tokio::spawn(async move {
                while let Ok(event) = rx.recv().await {
                    let mut conn_guard = task_writer.lock().await;
                    let _ =
                        kervan_core::ipc::events::send_team_event(&mut conn_guard, &event).await;
                }
            });

            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "subscribed": true,
                            "message": "Subscribed to team events"
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team {} is not actively running", team_id),
                    )
                    .await,
            );
        }
    }
}

#[cfg(test)]
mod team_trust_gate_tests {
    use super::*;
    use crate::engine::trust::{TrustGateConfig, TrustGrantVia, TrustScope};
    use std::path::Path;

    fn enabled_gate() -> TrustGateConfig {
        TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: Vec::new(),
        }
    }

    #[test]
    fn shadow_gate_is_a_spawn_noop() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = TrustGateConfig::default();
        let verdict = gate_team_target(&cfg, tmp.path(), Path::new("/nonexistent-home"));
        assert_eq!(verdict, Ok(engine::trust::TrustScopeStatus::Unchecked));
    }

    #[test]
    fn daemon_home_target_is_exempt_without_evaluation() {
        let tmp = tempfile::TempDir::new().unwrap();
        let verdict = gate_team_target(&enabled_gate(), tmp.path(), tmp.path());
        assert_eq!(verdict, Ok(engine::trust::TrustScopeStatus::Unchecked));
    }

    #[test]
    fn untrusted_spawn_is_refused_with_structured_error() {
        let tmp = tempfile::TempDir::new().unwrap();
        let verdict = gate_team_target(&enabled_gate(), tmp.path(), Path::new("/nonexistent-home"));
        let (message, data) = verdict.expect_err("untrusted spawn must refuse");
        assert!(message.contains("kervan trust add"), "{message}");
        assert_eq!(data["code"], "workspace_untrusted");
        assert_eq!(data["reason"], "new");
        assert_eq!(
            data["canonical_path"],
            engine::trust::canonicalize(tmp.path())
                .to_string_lossy()
                .as_ref()
        );
    }

    #[test]
    fn read_only_trusted_spawn_seeds_read_only_scope() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut gate = enabled_gate();
        gate.trusted_workspaces.push(engine::trust::build_entry(
            tmp.path(),
            TrustScope::ReadOnly,
            TrustGrantVia::Cli,
        ));
        let verdict = gate_team_target(&gate, tmp.path(), Path::new("/nonexistent-home"));
        assert_eq!(
            verdict,
            Ok(engine::trust::TrustScopeStatus::Trusted(
                TrustScope::ReadOnly
            ))
        );
    }
}
