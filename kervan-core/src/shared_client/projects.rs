use super::{report_send, JSONRPC_APP_ERROR, JSONRPC_PROJECT_ERROR};
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::{cwd_hash, switch_shared_client, SharedState};

// The list handler is its own module (#788), and it is declared here rather than in
// `mod.rs` only because that file sits at its length cap.
#[path = "projects_list.rs"]
mod projects_list;
pub(super) use projects_list::scm_projects_list;
// The remove handler is its own module (#788 B), for the same reason as the
// list handler: mod.rs and projects.rs are both at their length caps.
#[path = "projects_remove.rs"]
mod projects_remove;
pub(super) use projects_remove::scm_projects_remove;
// The create handler is its own module too: the gate-before-write sequence and
// its regression test must not push this file past its length cap (#867).
#[path = "projects_new.rs"]
mod projects_new;
pub(crate) use projects_new::scm_projects_new;
// The switch handler is its own module (#1193): registry lookups and the
// lock-scope regression test belong with it, away from the writer.
#[path = "projects_switch.rs"]
mod projects_switch;
pub(super) use projects_switch::scm_projects_switch;
#[cfg(test)]
#[path = "projects_persist_tests.rs"]
mod projects_persist_tests;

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
        report_send(
            "projects reply",
            conn_guard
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
                .await,
        );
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
            report_send("projects reply", conn_guard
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
                    .await,
);
        }
        Err(err) => {
            let mut conn_guard = writer.lock().await;
            report_send(
                "projects reply",
                conn_guard
                    .send_error(Some(id), JSONRPC_PROJECT_ERROR, err)
                    .await,
            );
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
            report_send(
                "projects reply",
                conn_guard
                    .send_response(id, serde_json::json!({"updated": true}))
                    .await,
            );
        }
        Err(e) => {
            report_send(
                "projects reply",
                conn_guard
                    .send_error(Some(id), JSONRPC_PROJECT_ERROR, e)
                    .await,
            );
        }
    }
}
