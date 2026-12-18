// Team abort / execute RPC handlers (split from team.rs).
use super::*;

pub(crate) async fn scm_team_abort(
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

pub(crate) async fn scm_team_execute(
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
