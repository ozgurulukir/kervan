//! `projectsNew`: trust gate first, then register and scaffold (#867).

use super::{JSONRPC_APP_ERROR, JSONRPC_PROJECT_ERROR};
use std::path::PathBuf;
use std::sync::Arc;

use kervan_core::engine::shared_session::{ClientId, SharedSession};
use kervan_core::ipc::protocol::RequestId;

use super::super::WriterRef;
use super::switch_shared_client;
use crate::SharedState;

/// Distinguishes a trust refusal from an ordinary registration failure so the
/// handler can keep its established error codes.
#[derive(Debug)]
pub(crate) enum ProjectsNewError {
    Trust(String),
    Other(String),
}

/// Register and scaffold a new workspace **only after** the trust gate allows
/// it (#867).
///
/// The old order registered the project and wrote `.kervan/` and then let
/// `switch_shared_client` discover the refusal, so a failed `projectsNew`
/// still left both durable effects behind and the error was a lie. The gate is
/// now the first fallible step, so a refusal has zero writes.
pub(crate) async fn create_project_workspace(
    registry: &crate::engine::projects::ProjectRegistry,
    trust_gate: &crate::engine::trust::TrustGateConfig,
    target: &std::path::Path,
    description: String,
    is_home: bool,
) -> Result<(crate::engine::projects::ProjectEntry, std::path::PathBuf), ProjectsNewError> {
    let checked = crate::trust_gate::check_client_workspace(trust_gate, target, is_home)
        .map_err(ProjectsNewError::Trust)?;
    let target = checked.path;

    let project = registry
        .register(target.to_string_lossy().to_string(), description)
        .await
        .map_err(ProjectsNewError::Other)?;

    // Auto-scaffold. Failures are diagnostics, not refusals: the project is
    // already registered and the caller can open an empty workspace.
    let kervan_dir = target.join(".kervan");
    if !tokio::fs::try_exists(&kervan_dir).await.unwrap_or(false) {
        if let Err(e) = tokio::fs::create_dir_all(&kervan_dir).await {
            kervan_core::log_lifecycle!(
                warn,
                "[projects] WARNING: could not create {}: {}",
                kervan_dir.display(),
                e
            );
        }
        if let Err(e) =
            tokio::fs::write(kervan_dir.join("KERVAN.md"), "# Project Instructions\n\n").await
        {
            kervan_core::log_lifecycle!(
                warn,
                "[projects] WARNING: could not write KERVAN.md: {}",
                e
            );
        }
        if let Err(e) = tokio::fs::write(kervan_dir.join("mcp.json"), "{\"mcpServers\":{}}\n").await
        {
            kervan_core::log_lifecycle!(
                warn,
                "[projects] WARNING: could not write mcp.json: {}",
                e
            );
        }
        if let Err(e) = tokio::fs::create_dir_all(kervan_dir.join("skills")).await {
            kervan_core::log_lifecycle!(
                warn,
                "[projects] WARNING: could not create skills dir: {}",
                e
            );
        }
    }
    Ok((project, target))
}

pub(crate) async fn scm_projects_new(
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
        super::super::log_send(
            conn_guard
                .send_error(
                    Some(id),
                    JSONRPC_APP_ERROR,
                    format!("Directory does not exist: {}", expanded),
                )
                .await,
        );
    } else {
        let desc = description.unwrap_or_else(|| {
            abs_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| expanded.clone())
        });
        let trust_gate = shared
            .kervan_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .trust_gate
            .clone();
        let is_home = abs_path == crate::startup::home_directory();
        match create_project_workspace(
            &shared.project_registry,
            &trust_gate,
            &abs_path,
            desc,
            is_home,
        )
        .await
        {
            Ok((project, target)) => {
                // #952: the trust gate accepted the workspace, but the web
                // gateway enforces its own allowed-roots admission gate — warn
                // when the new project sits outside every effective root.
                let config_roots = {
                    let cfg = shared
                        .kervan_config
                        .read()
                        .unwrap_or_else(|e| e.into_inner());
                    cfg.web
                        .as_ref()
                        .map(|web| web.allowed_roots.clone())
                        .unwrap_or_default()
                };
                crate::shared_client::web_roots::warn_if_web_gateway_would_refuse(
                    &target,
                    &config_roots,
                );
                match switch_shared_client(
                    shared,
                    writer,
                    session,
                    client_id,
                    broadcast_handle,
                    session_id,
                    work_cwd,
                    target,
                )
                .await
                {
                    Ok(message_count) => {
                        let mut conn_guard = writer.lock().await;
                        super::super::log_send(
                            conn_guard
                                .send_response(
                                    id,
                                    serde_json::json!({
                                        "project": project,
                                        "switched": true,
                                        "message_count": message_count,
                                        "session_id": session_id,
                                    }),
                                )
                                .await,
                        );
                    }
                    Err(error) => {
                        let mut conn_guard = writer.lock().await;
                        super::super::log_send(
                            conn_guard
                                .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                                .await,
                        );
                    }
                }
            }
            Err(ProjectsNewError::Trust(error)) => {
                let mut conn_guard = writer.lock().await;
                super::super::log_send(
                    conn_guard
                        .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                        .await,
                );
            }
            // A registry refusal (e.g. a duplicate path) is a project error,
            // like every other registry/trust-gate refusal on this surface.
            Err(ProjectsNewError::Other(error)) => {
                let mut conn_guard = writer.lock().await;
                super::super::log_send(
                    conn_guard
                        .send_error(Some(id), JSONRPC_PROJECT_ERROR, error)
                        .await,
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "projects_new_tests.rs"]
mod projects_new_tests;
