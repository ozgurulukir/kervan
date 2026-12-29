//! `permissions.setMode` — parse, apply and persist a permission mode (#681).
//!
//! Kept beside the rest of the permission handlers rather than inside them so
//! the wire contract (refuse what cannot be honoured) has room for its tests.

use kervan_core::ipc::protocol::{RequestId, JSONRPC_INVALID_PARAMS};
use kervan_core::permissions;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::WriterRef;
use crate::SharedState;

pub(super) async fn scm_permissions_set_mode(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    mode: String,
) {
    match apply_mode_update(
        Arc::clone(&shared.permission_manager),
        &mode,
        &shared.config_path,
        super::permissions::persist_permission_context_at,
    )
    .await
    {
        Ok(applied) => {
            let canonical = serde_json::to_value(&applied).unwrap_or(serde_json::Value::Null);
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "success": true,
                        "mode": canonical,
                        "message": format!("Permission mode updated to {}", applied_str(applied)),
                    }),
                )
                .await);
        }
        Err(message) => {
            let mut g = writer.lock().await;
            super::log_send(
                g.send_error(Some(id), JSONRPC_INVALID_PARAMS, message)
                    .await,
            );
        }
    }
}

/// Canonical wire spelling of a mode, for the success message (#681).
fn applied_str(mode: permissions::manager::PermissionMode) -> &'static str {
    use permissions::manager::PermissionMode;
    match mode {
        PermissionMode::Default => "default",
        PermissionMode::Plan => "plan",
        PermissionMode::BypassPermissions => "bypass",
    }
}

/// Apply a wire mode string to the live manager (#681).
///
/// Parse, mutate and persist in one place, with persistence injected so the
/// refusal path is testable without a socket or the real `~/.kervan`: a mode
/// this daemon cannot honour must leave the manager untouched and write
/// nothing. The manager lock is released before `persist` runs, so config I/O
/// never happens under it (`AGENTS.md` §3 D); the injected persister re-clones
/// the live context under the persist mutex so a stale clone cannot overwrite
/// newer grants (#1395).
pub(super) async fn apply_mode_update<F, Fut>(
    manager: Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
    mode: &str,
    config_path: &Path,
    persist: F,
) -> Result<permissions::manager::PermissionMode, String>
where
    F: FnOnce(PathBuf, Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let parsed = permissions::manager::parse_mode_str(mode)
        .ok_or_else(|| format!("Unsupported mode: {mode}"))?;
    {
        let mgr = manager.write().await;
        mgr.set_mode(parsed.clone());
    }
    persist(config_path.to_path_buf(), manager).await;
    Ok(parsed)
}

#[cfg(test)]
#[path = "permissions_mode_tests.rs"]
mod tests;
