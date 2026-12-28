//! `projectsSwitch` / `projectsFocus` handler (#1193). Split out so the
//! registry lookups can run before any writer guard is taken.
#[cfg(test)]
#[path = "projects_switch_tests.rs"]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::engine::projects::{ProjectEntry, ProjectRegistry};
use kervan_core::engine::shared_session::{ClientId, SharedSession};
use kervan_core::ipc::protocol::RequestId;

use super::{report_send, WriterRef, JSONRPC_APP_ERROR, JSONRPC_PROJECT_ERROR};
use crate::{cwd_hash, switch_shared_client, SharedState};

/// Resolve by id prefix, 1-based display index, exact cwd, or unique hash prefix.
/// Pure with respect to the IPC writer: call this BEFORE locking it.
pub(super) async fn resolve_project_query(
    registry: &ProjectRegistry,
    clean_query: &str,
) -> Result<ProjectEntry, String> {
    match registry.find_project(clean_query).await {
        Ok(project) => Ok(project),
        Err(error) => {
            if let Ok(idx) = clean_query.parse::<usize>() {
                let projects = registry.list().await;
                if idx >= 1 && idx <= projects.len() {
                    Ok(projects[idx - 1].clone())
                } else {
                    Err(error)
                }
            } else {
                let prefix_hash = clean_query
                    .split_once('-')
                    .map(|(h, _)| h)
                    .unwrap_or(clean_query);
                let projects = registry.list().await;
                let mut matches: Vec<_> = projects
                    .into_iter()
                    .filter(|p| {
                        p.cwd == clean_query || {
                            let h = cwd_hash(&p.cwd);
                            h.starts_with(prefix_hash) || prefix_hash.starts_with(&h)
                        }
                    })
                    .collect();
                if matches.len() == 1 {
                    Ok(matches.remove(0))
                } else {
                    Err(error)
                }
            }
        }
    }
}

pub(crate) async fn scm_projects_switch(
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
                report_send(
                    "projects switch home",
                    conn_guard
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
                        .await,
                );
            }
            Err(error) => {
                let mut conn_guard = writer.lock().await;
                report_send(
                    "projects switch home",
                    conn_guard
                        .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                        .await,
                );
            }
        }
        return;
    }

    // #1193: registry work happens with NO writer guard held. The old code
    // locked the writer here and awaited find_project/list under it, stalling
    // every other writer on this connection.
    let project_res = resolve_project_query(&shared.project_registry, clean_query).await;
    match project_res {
        Ok(project) => {
            let abs_cwd = PathBuf::from(&project.cwd);
            if !abs_cwd.is_dir() {
                let mut conn_guard = writer.lock().await;
                report_send(
                    "projects switch missing directory",
                    conn_guard
                        .send_error(
                            Some(id),
                            JSONRPC_APP_ERROR,
                            format!("Directory does not exist: {}", project.cwd),
                        )
                        .await,
                );
            } else {
                // Persist the access timestamp before switching so a failed
                // registry write fails the RPC instead of reporting a switch
                // whose timestamp never reached disk.
                if let Err(error) = shared.project_registry.touch(&project.cwd).await {
                    let mut conn_guard = writer.lock().await;
                    report_send(
                        "projects switch persist failure",
                        conn_guard
                            .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                            .await,
                    );
                    return;
                }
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
                        report_send(
                            "projects switch success",
                            conn_guard
                                .send_response(
                                    id,
                                    serde_json::json!({
                                        "project": project,
                                        "message_count": message_count,
                                        "session_id": session_id,
                                    }),
                                )
                                .await,
                        );
                    }
                    Err(error) => {
                        let mut conn_guard = writer.lock().await;
                        report_send(
                            "projects switch failure",
                            conn_guard
                                .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                                .await,
                        );
                    }
                }
            }
        }
        // One code for every failed project lookup, whether the id was absent,
        // ambiguous, out of range, or a malformed hash prefix (#1193).
        Err(error) => {
            let mut conn_guard = writer.lock().await;
            report_send(
                "projects switch lookup",
                conn_guard
                    .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                    .await,
            );
        }
    }
}
