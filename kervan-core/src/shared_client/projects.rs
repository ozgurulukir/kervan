use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::engine::shared_session::{ClientId, SharedSession};
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::{cwd_hash, switch_shared_client, SharedState};

pub(super) async fn scm_projects_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let projects = shared.project_registry.list().await;
    let all_teams = shared.team_executor.list_teams().await;

    // Enrich each project with its session_id and active background teams, and
    // with whether its directory still exists (#788). That last one is the only
    // fact here that comes from the filesystem rather than the registry: an entry
    // outlives the workspace it names, and every surface that offers it as
    // something to open — the web sidebar, `/project list` — then offers a
    // refusal. `exists: false` is what lets them say so before the click.
    let mut enriched: Vec<serde_json::Value> = Vec::with_capacity(projects.len());
    for p in projects.iter() {
        let session_key = cwd_hash(&p.cwd);
        let active_teams: Vec<_> = all_teams
            .iter()
            .filter(|t| {
                t.status == kervan_core::engine::team::types::TeamStatus::Running
                    && t.cwd
                        .as_ref()
                        .map(|c| std::path::Path::new(c) == std::path::Path::new(&p.cwd))
                        .unwrap_or(false)
            })
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "task": t.task,
                    "mode": t.mode.to_string(),
                    "agent_count": t.agents.len(),
                })
            })
            .collect();
        let mut v = serde_json::to_value(p).unwrap_or_default();
        v["session_id"] = serde_json::json!(session_key);
        v["active_teams"] = serde_json::json!(active_teams);
        v["exists"] = serde_json::json!(kervan_core::engine::projects::cwd_exists(&p.cwd).await);
        enriched.push(v);
    }
    let count = enriched.len();
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_response(
            id,
            serde_json::json!({"projects": enriched, "count": count}),
        )
        .await;
}

pub(super) async fn scm_projects_status(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    id_prefix: String,
) {
    let prefix = id_prefix.trim();
    let clean_prefix = if let Some(stripped) = prefix.strip_prefix("status ") {
        stripped.trim()
    } else {
        prefix
    };

    if clean_prefix.eq_ignore_ascii_case("home") {
        let abs_cwd = crate::startup::home_directory();
        let all_teams = shared.team_executor.list_teams().await;
        let home_teams: Vec<_> = all_teams
            .into_iter()
            .filter(|t| {
                t.cwd
                    .as_ref()
                    .map(|c| std::path::Path::new(c) == abs_cwd)
                    .unwrap_or(false)
            })
            .collect();

        let active_teams: Vec<_> = home_teams
            .iter()
            .filter(|t| t.status == kervan_core::engine::team::types::TeamStatus::Running)
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "task": t.task,
                    "mode": t.mode.to_string(),
                    "agent_count": t.agents.len(),
                    "total_tokens": t.total_tokens,
                    "total_cost_usd": t.total_cost_usd,
                })
            })
            .collect();

        let recent_teams: Vec<_> = home_teams
            .iter()
            .filter(|t| t.status != kervan_core::engine::team::types::TeamStatus::Running)
            .take(5)
            .map(|t| {
                serde_json::json!({
                    "id": t.id,
                    "status": t.status.to_string(),
                    "task": t.task,
                    "mode": t.mode.to_string(),
                    "agent_count": t.agents.len(),
                })
            })
            .collect();

        let mut conn_guard = writer.lock().await;
        let _ = conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "project": {
                        "id": "home",
                        "name": "Home HQ",
                        "cwd": abs_cwd.to_string_lossy(),
                        "description": "Global Command HQ",
                        "created_at": 0,
                        "last_accessed": 0,
                        "session_id": "home",
                    },
                    "active_teams": active_teams,
                    "recent_teams": recent_teams,
                }),
            )
            .await;
        return;
    }

    let project_res = match shared.project_registry.find_project(clean_prefix).await {
        Ok(p) => Ok(p),
        Err(e) => {
            if let Ok(idx) = clean_prefix.parse::<usize>() {
                let projects = shared.project_registry.list().await;
                if idx >= 1 && idx <= projects.len() {
                    Ok(projects[idx - 1].clone())
                } else {
                    Err(e)
                }
            } else {
                Err(e)
            }
        }
    };

    match project_res {
        Ok(project) => {
            let all_teams = shared.team_executor.list_teams().await;
            let project_teams: Vec<_> = all_teams
                .into_iter()
                .filter(|t| {
                    t.cwd
                        .as_ref()
                        .map(|c| std::path::Path::new(c) == std::path::Path::new(&project.cwd))
                        .unwrap_or(false)
                })
                .collect();

            let active_teams: Vec<_> = project_teams
                .iter()
                .filter(|t| t.status == kervan_core::engine::team::types::TeamStatus::Running)
                .map(|t| {
                    serde_json::json!({
                        "id": t.id,
                        "task": t.task,
                        "mode": t.mode.to_string(),
                        "agent_count": t.agents.len(),
                        "total_tokens": t.total_tokens,
                        "total_cost_usd": t.total_cost_usd,
                    })
                })
                .collect();

            let recent_teams: Vec<_> = project_teams
                .iter()
                .filter(|t| t.status != kervan_core::engine::team::types::TeamStatus::Running)
                .take(5)
                .map(|t| {
                    serde_json::json!({
                        "id": t.id,
                        "status": t.status.to_string(),
                        "task": t.task,
                        "mode": t.mode.to_string(),
                        "agent_count": t.agents.len(),
                    })
                })
                .collect();

            let session_key = cwd_hash(&project.cwd);
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "project": {
                            "id": project.id,
                            "name": std::path::Path::new(&project.cwd).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| project.id.clone()),
                            "cwd": project.cwd,
                            "description": project.description,
                            "created_at": project.created_at,
                            "last_accessed": project.last_accessed,
                            "session_id": session_key,
                        },
                        "active_teams": active_teams,
                        "recent_teams": recent_teams,
                    }),
                )
                .await;
        }
        Err(err) => {
            let mut conn_guard = writer.lock().await;
            let _ = conn_guard.send_error(Some(id), -32000, err).await;
        }
    }
}

pub(super) async fn scm_projects_switch(
    shared: &SharedState,
    writer: WriterRef<'_>,
    session: &mut Arc<SharedSession>,
    client_id: &mut ClientId,
    broadcast_handle: &mut tokio::task::JoinHandle<()>,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
    id: RequestId,
    id_prefix: String,
) {
    let prefix = id_prefix.trim();
    let clean_query = if let Some(stripped) = prefix.strip_prefix("focus ") {
        stripped.trim()
    } else if let Some(stripped) = prefix.strip_prefix("switch ") {
        stripped.trim()
    } else {
        prefix
    };

    if clean_query.eq_ignore_ascii_case("home") {
        let abs_cwd = crate::startup::home_directory();
        match switch_shared_client(
            shared,
            writer,
            session,
            client_id,
            broadcast_handle,
            session_id,
            work_cwd,
            abs_cwd.clone(),
        )
        .await
        {
            Ok(message_count) => {
                let mut conn_guard = writer.lock().await;
                let _ = conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "project": {
                                "id": "home",
                                "name": "Home HQ",
                                "cwd": abs_cwd.to_string_lossy(),
                                "description": "Global Command HQ",
                            },
                            "message_count": message_count,
                            "session_id": session_id,
                        }),
                    )
                    .await;
            }
            Err(error) => {
                let mut conn_guard = writer.lock().await;
                let _ = conn_guard.send_error(Some(id), -32003, error).await;
            }
        }
        return;
    }

    let mut conn_guard = writer.lock().await;
    let project_res = match shared.project_registry.find_project(clean_query).await {
        Ok(p) => Ok(p),
        Err(e) => {
            // Check numeric 1-based index
            if let Ok(idx) = clean_query.parse::<usize>() {
                let projects = shared.project_registry.list().await;
                if idx >= 1 && idx <= projects.len() {
                    Ok(projects[idx - 1].clone())
                } else {
                    Err(e)
                }
            } else {
                let prefix_hash = clean_query
                    .split_once('-')
                    .map(|(h, _)| h)
                    .unwrap_or(clean_query);
                let projects = shared.project_registry.list().await;
                let matches: Vec<_> = projects
                    .into_iter()
                    .filter(|p| {
                        p.cwd == clean_query || {
                            let h = cwd_hash(&p.cwd);
                            h.starts_with(prefix_hash) || prefix_hash.starts_with(&h)
                        }
                    })
                    .collect();
                if matches.len() == 1 {
                    Ok(matches.into_iter().next().unwrap())
                } else {
                    Err(e)
                }
            }
        }
    };
    match project_res {
        Ok(project) => {
            let abs_cwd = std::path::PathBuf::from(&project.cwd);
            if !abs_cwd.is_dir() {
                let _ = conn_guard
                    .send_error(
                        Some(id),
                        -32000,
                        format!("Directory does not exist: {}", project.cwd),
                    )
                    .await;
            } else {
                drop(conn_guard);
                match switch_shared_client(
                    shared,
                    writer,
                    session,
                    client_id,
                    broadcast_handle,
                    session_id,
                    work_cwd,
                    abs_cwd.clone(),
                )
                .await
                {
                    Ok(message_count) => {
                        shared.project_registry.touch(&project.cwd).await;
                        let mut conn_guard = writer.lock().await;
                        let _ = conn_guard
                            .send_response(
                                id,
                                serde_json::json!({
                                    "project": project,
                                    "message_count": message_count,
                                    "session_id": session_id,
                                }),
                            )
                            .await;
                    }
                    Err(error) => {
                        let mut conn_guard = writer.lock().await;
                        let _ = conn_guard.send_error(Some(id), -32003, error).await;
                    }
                }
            }
        }
        Err(e) => {
            let _ = conn_guard.send_error(Some(id), -32000, e).await;
        }
    }
}

pub(super) async fn scm_projects_new(
    shared: &SharedState,
    writer: WriterRef<'_>,
    session: &mut Arc<SharedSession>,
    client_id: &mut ClientId,
    broadcast_handle: &mut tokio::task::JoinHandle<()>,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
    id: RequestId,
    cwd: String,
    description: Option<String>,
) {
    let expanded = if cwd.starts_with('~') {
        let home = crate::brand::user_home_opt().unwrap_or_default();
        cwd.replacen('~', &home.to_string_lossy(), 1)
    } else if std::path::Path::new(&cwd).is_relative() {
        work_cwd.join(&cwd).to_string_lossy().to_string()
    } else {
        cwd.clone()
    };
    let abs_path = std::path::PathBuf::from(&expanded);
    if !abs_path.is_dir() {
        let mut conn_guard = writer.lock().await;
        let _ = conn_guard
            .send_error(
                Some(id),
                -32000,
                format!("Directory does not exist: {}", expanded),
            )
            .await;
    } else {
        let desc = description.unwrap_or_else(|| {
            abs_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| expanded.clone())
        });
        let mut conn_guard = writer.lock().await;
        match shared
            .project_registry
            .register(expanded.clone(), desc)
            .await
        {
            Ok(project) => {
                // Auto-scaffold
                let kervan_dir = abs_path.join(".kervan");
                if !kervan_dir.exists() {
                    if let Err(e) = std::fs::create_dir_all(&kervan_dir) {
                        eprintln!(
                            "[projects] WARNING: could not create {}: {}",
                            kervan_dir.display(),
                            e
                        );
                    }
                    if let Err(e) =
                        std::fs::write(kervan_dir.join("KERVAN.md"), "# Project Instructions\n\n")
                    {
                        eprintln!("[projects] WARNING: could not write KERVAN.md: {}", e);
                    }
                    if let Err(e) =
                        std::fs::write(kervan_dir.join("mcp.json"), "{\"mcpServers\":{}}\n")
                    {
                        eprintln!("[projects] WARNING: could not write mcp.json: {}", e);
                    }
                    if let Err(e) = std::fs::create_dir_all(kervan_dir.join("skills")) {
                        eprintln!("[projects] WARNING: could not create skills dir: {}", e);
                    }
                }
                drop(conn_guard);
                match switch_shared_client(
                    shared,
                    writer,
                    session,
                    client_id,
                    broadcast_handle,
                    session_id,
                    work_cwd,
                    abs_path,
                )
                .await
                {
                    Ok(message_count) => {
                        let mut conn_guard = writer.lock().await;
                        let _ = conn_guard
                            .send_response(
                                id,
                                serde_json::json!({
                                    "project": project,
                                    "switched": true,
                                    "message_count": message_count,
                                    "session_id": session_id,
                                }),
                            )
                            .await;
                    }
                    Err(error) => {
                        let mut conn_guard = writer.lock().await;
                        let _ = conn_guard.send_error(Some(id), -32003, error).await;
                    }
                }
            }
            Err(e) => {
                let _ = conn_guard.send_error(Some(id), -32000, e).await;
            }
        }
    }
}

pub(super) async fn scm_projects_update_desc(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    id_prefix: String,
    description: String,
) {
    let mut conn_guard = writer.lock().await;
    match shared
        .project_registry
        .update_description(&id_prefix, description)
        .await
    {
        Ok(()) => {
            let _ = conn_guard
                .send_response(id, serde_json::json!({"updated": true}))
                .await;
        }
        Err(e) => {
            let _ = conn_guard.send_error(Some(id), -32000, e).await;
        }
    }
}
