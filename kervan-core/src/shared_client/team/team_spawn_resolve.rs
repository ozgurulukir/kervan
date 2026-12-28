// Team payload/DAG resolution shared by the spawn-and-run handler.
use super::*;

use engine::team::{AgentTeam, TeamConfig, TeamExecutor, TeamMode};

/// Resolve the optional `project` argument of team-spawn RPCs through the
/// shared project resolver. An ambiguous query never falls through to the
/// raw directory path, so both spawn surfaces agree with the other project
/// resolution surfaces (#1437).
pub(crate) async fn resolve_spawn_project(
    shared: &SharedState,
    project: Option<&str>,
    work_cwd: &std::path::Path,
) -> Result<(PathBuf, Option<Arc<engine::memory::MemoryStore>>), String> {
    let Some(proj_query) = project else {
        return Ok((work_cwd.to_path_buf(), None));
    };
    let trimmed = proj_query.trim();
    if trimmed.eq_ignore_ascii_case("home") {
        return Ok((
            crate::startup::home_directory(),
            Some(Arc::new(engine::memory::MemoryStore::load())),
        ));
    }

    let cwd = match shared.project_registry.find_project(trimmed).await {
        Ok(entry) => PathBuf::from(&entry.cwd),
        Err(e) => {
            let p = PathBuf::from(trimmed);
            if !engine::projects::is_ambiguous_error(&e) && p.is_dir() {
                p
            } else {
                return Err(format!(
                    "Cannot resolve target project '{}': {}",
                    trimmed, e
                ));
            }
        }
    };
    // Project memory when the workspace has `.kervan/`, else the resolved
    // state root; `no_root()` (inert, seeds nothing) when neither exists (#669).
    Ok((
        cwd.clone(),
        Some(Arc::new(engine::memory::MemoryStore::load_for_project(
            &cwd,
        ))),
    ))
}

/// Resolve an explicit team payload or a DAG file, else create a fresh team.
/// `Err(())` means the handler already replied with an error and must stop.
pub(crate) async fn resolve_team_for_run(
    team_override: Option<serde_json::Value>,
    task: &str,
    team_mode: TeamMode,
    target_cwd: &std::path::Path,
    executor: &TeamExecutor,
    config: TeamConfig,
    writer: WriterRef<'_>,
    id: RequestId,
) -> Result<(AgentTeam, bool), ()> {
    match team_override {
        Some(team_val) => match serde_json::from_value::<AgentTeam>(team_val) {
            Ok(t) => Ok((t, true)),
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
                Err(())
            }
        },
        None => {
            let trimmed = task.trim();
            let mut resolved_dag: Option<AgentTeam> = None;
            if team_mode == TeamMode::Dag {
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
                Ok((t, true))
            } else if team_mode == TeamMode::Dag {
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
                Err(())
            } else {
                match executor.create_team(task.to_string(), config).await {
                    Ok(t) => Ok((t, false)),
                    Err(e) => {
                        let mut conn_guard = writer.lock().await;
                        super::log_send(
                            conn_guard
                                .send_error(Some(id), JSONRPC_APP_ERROR, e.message)
                                .await,
                        );
                        Err(())
                    }
                }
            }
        }
    }
}
