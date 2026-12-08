//! Team workflow execution (`run`) and attach commands.

use std::path::Path;

use crate::engine::team::types::{AgentTeam, SubAgent};
use crate::ipc::protocol::RequestId;
use crate::team_cli::catalog_cli::check_artifact_freshness;
use crate::team_cli::client::{
    connect_to_daemon, connect_to_daemon_at, resolve_daemon_socket, DAEMON_INIT_REJECTION_PREFIX,
};
use crate::team_cli::cockpit::run_event_loop;
use crate::team_cli::dag::{cmd_validate, load_dag, resolve_dag_path};
use crate::team_cli::registry::cmd_match;
use crate::team_cli::renderer::CockpitRenderer;

pub async fn detect_fresh_skip(
    team: &AgentTeam,
    catalog_path_override: Option<&Path>,
) -> Vec<String> {
    let non_leaves: std::collections::HashSet<&str> = team
        .agents
        .iter()
        .flat_map(|a| a.dependencies.iter().map(|s| s.as_str()))
        .collect();
    let leaf_agents: Vec<&SubAgent> = team
        .agents
        .iter()
        .filter(|a| !non_leaves.contains(a.id.as_str()))
        .collect();

    let mut all_fresh = true;
    let mut fresh_paths = Vec::new();

    for leaf in &leaf_agents {
        if let Some(ref out_p) = leaf.output_file {
            if let Some(status_val) = check_artifact_freshness(out_p, catalog_path_override).await {
                let is_fresh = status_val
                    .get("status")
                    .or_else(|| status_val.get("type"))
                    .and_then(|v| v.as_str())
                    == Some("fresh");
                if is_fresh {
                    fresh_paths.push(out_p.clone());
                    continue;
                }
            }
            all_fresh = false;
            break;
        } else {
            all_fresh = false;
            break;
        }
    }

    if !leaf_agents.is_empty() && all_fresh && !fresh_paths.is_empty() {
        fresh_paths
    } else {
        Vec::new()
    }
}

pub async fn cmd_run(
    target: &str,
    step_by_step: bool,
    output_path: Option<&str>,
    if_stale: bool,
) -> Result<(), String> {
    cmd_run_in(target, step_by_step, output_path, if_stale, None).await
}

pub async fn cmd_run_in(
    target: &str,
    step_by_step: bool,
    output_path: Option<&str>,
    if_stale: bool,
    catalog_path_override: Option<&Path>,
) -> Result<(), String> {
    let (mut team_opt, is_file) = if Path::new(target).exists() {
        let team = load_dag(target)?;
        (Some(team), true)
    } else if let Ok(path) = resolve_dag_path(target) {
        let team = load_dag(&path)?;
        (Some(team), true)
    } else {
        (None, false)
    };

    if let Some(out_p) = output_path {
        if let Some(ref mut team) = team_opt {
            let is_dir = out_p.ends_with('/') || out_p.ends_with('\\') || Path::new(out_p).is_dir();
            if is_dir {
                let out_dir = out_p.trim_end_matches('/').trim_end_matches('\\');
                for agent in &mut team.agents {
                    let ext = agent
                        .output_file
                        .as_ref()
                        .and_then(|p| Path::new(p).extension().and_then(|e| e.to_str()))
                        .unwrap_or_else(|| {
                            if agent.prompt.to_lowercase().contains("html") {
                                "html"
                            } else {
                                "md"
                            }
                        });
                    agent.output_file = Some(format!("{}/{}.{}", out_dir, agent.id, ext));
                }
            } else {
                let non_leaves: std::collections::HashSet<&str> = team
                    .agents
                    .iter()
                    .flat_map(|a| a.dependencies.iter().map(|s| s.as_str()))
                    .collect();
                let leaf_ids: Vec<String> = team
                    .agents
                    .iter()
                    .filter(|a| !non_leaves.contains(a.id.as_str()))
                    .map(|a| a.id.clone())
                    .collect();

                let target_agent_id = leaf_ids
                    .last()
                    .cloned()
                    .or_else(|| team.agents.last().map(|a| a.id.clone()));
                if let Some(id) = target_agent_id {
                    if let Some(agent) = team.get_agent_mut(&id) {
                        agent.output_file = Some(out_p.to_string());
                    }
                }
            }
        }
    }

    if if_stale {
        if let Some(ref team) = team_opt {
            let fresh_paths = detect_fresh_skip(team, catalog_path_override).await;
            if !fresh_paths.is_empty() {
                println!("⚡ Deliverable is fresh. Skipping execution.");
                for p in &fresh_paths {
                    println!("   Cached deliverable: {}", p);
                }
                return Ok(());
            }
        }
    }

    let socket_path = resolve_daemon_socket();
    let conn_res = match socket_path {
        Some(ref p) => connect_to_daemon_at(p).await,
        None => Err("No daemon socket found".to_string()),
    };

    match conn_res {
        Ok(mut conn) => {
            println!("⚡ Connected to Kervan daemon. Launching team execution...\n");

            let (mode, task, count, team_payload) = if let Some(ref team) = team_opt {
                (
                    "dag".to_string(),
                    team.task.clone(),
                    None,
                    Some(serde_json::to_value(team).map_err(|e| e.to_string())?),
                )
            } else {
                ("parallel".to_string(), target.to_string(), Some(2), None)
            };

            let spawn_params = serde_json::json!({
                "mode": mode,
                "task": task,
                "count": count,
                "step_by_step": step_by_step,
                "team": team_payload,
            });

            conn.send_request("teamSpawnAndRun", spawn_params, RequestId::Number(10))
                .await
                .map_err(|e| format!("Failed to send teamSpawnAndRun: {}", e))?;

            let mut renderer = CockpitRenderer::new();
            run_event_loop(&mut conn, &mut renderer, "").await
        }
        Err(err) => {
            if let Some(reason) = err.strip_prefix(DAEMON_INIT_REJECTION_PREFIX) {
                // The daemon answered but refused the handshake: a local
                // fallback would hide the real cause behind "not reachable".
                return Err(format!(
                    "Daemon rejected team initialization: {}",
                    reason.trim()
                ));
            }
            println!("⚠️  Daemon is not reachable ({}).", err);
            println!("    Falling back to offline DAG validation:\n");

            if is_file {
                let path = if Path::new(target).exists() {
                    target.to_string()
                } else {
                    resolve_dag_path(target)?
                };
                cmd_validate(&path)
            } else {
                cmd_match(target)
            }
        }
    }
}

pub async fn cmd_attach(team_id: &str) -> Result<(), String> {
    let mut conn = connect_to_daemon().await?;

    println!("🔗 Attaching to active team: {}\n", team_id);

    let sub_params = serde_json::json!({ "team_id": team_id });
    conn.send_request("teamSubscribe", sub_params, RequestId::Number(2))
        .await
        .map_err(|e| format!("Failed to subscribe to team: {}", e))?;

    let status_params = serde_json::json!({ "team_id": team_id });
    conn.send_request("teamStatus", status_params, RequestId::Number(3))
        .await
        .map_err(|e| format!("Failed to request status: {}", e))?;

    let mut renderer = CockpitRenderer::new();
    renderer.team_id = Some(team_id.to_string());

    run_event_loop(&mut conn, &mut renderer, team_id).await
}
