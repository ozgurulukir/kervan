use super::{JSONRPC_APP_ERROR, JSONRPC_PROJECT_ERROR};
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

/// Remove a registry entry — state only, never the directory (#788 B).
///
/// A project with a running team must fail closed: removing it would orphan the
/// run, which keeps writing into a workspace the operator can no longer address
/// from the registry. The same guard is applied by `ProjectTool(operation:
/// "remove")`; this handler is the operator-facing surface (`/project remove`).
pub(crate) async fn scm_projects_remove(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    id_prefix: String,
) {
    // Resolve first so the guard is evaluated against the entry's cwd, not the
    // raw user input (an id prefix is not a path).
    let project = match shared.project_registry.find_project(id_prefix.trim()).await {
        Ok(p) => p,
        Err(err) => {
            if let Ok(idx) = id_prefix.trim().parse::<usize>() {
                let projects = shared.project_registry.list().await;
                if idx >= 1 && idx <= projects.len() {
                    projects[idx - 1].clone()
                } else {
                    let mut conn_guard = writer.lock().await;
                    super::super::log_send(
                        conn_guard
                            .send_error(Some(id), JSONRPC_PROJECT_ERROR, err)
                            .await,
                    );
                    return;
                }
            } else {
                let mut conn_guard = writer.lock().await;
                super::super::log_send(
                    conn_guard
                        .send_error(Some(id), JSONRPC_PROJECT_ERROR, err)
                        .await,
                );
                return;
            }
        }
    };

    // `ProjectRegistry::remove` owns the active-team guard, so this surface and
    // `ProjectTool` cannot disagree about what counts as a running team.
    match shared.project_registry.remove(&project.id).await {
        Ok(removed) => {
            let mut conn_guard = writer.lock().await;
            super::super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({ "removed": true, "project": removed }),
                    )
                    .await,
            );
        }
        Err(err) => {
            let mut conn_guard = writer.lock().await;
            super::super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_APP_ERROR, err)
                    .await,
            );
        }
    }
}
