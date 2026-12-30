use std::path::PathBuf;

use kervan_core::discovery;
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

/// Synthesized `runtime` for a discovered server that has no live slot
/// (`listMcpServers`, #1333): either MCP is switched off, or the spec was
/// discovered since the last reconcile. The `state` string stays
/// `requires_restart` / `disabled_by_config` (wire compatibility with the
/// existing CLI/UI), and `reason` names the live remedy (`kervan config
/// reload`, #1333).
pub(super) fn unconnected_runtime(mcp_enabled: bool) -> serde_json::Value {
    serde_json::json!({
        "state": if mcp_enabled { "requires_restart" } else { "disabled_by_config" },
        "reason": if mcp_enabled {
            "not connected yet — run `kervan config reload` to apply (or restart the daemon)"
        } else {
            "mcp_enabled is false — set it to true and reload to connect"
        }
    })
}

/// `runtime` block of one `listMcpServers` entry (#1333): the live slot's
/// status, or the synthesized unconnected runtime for a discovered spec with
/// no slot (either MCP is switched off, or the spec appeared since the last
/// reconcile).
pub(super) fn server_runtime(
    status: Option<&kervan_core::mcp::ServerStatus>,
    mcp_enabled: bool,
) -> serde_json::Value {
    match status {
        Some(st) => serde_json::to_value(st).unwrap_or(serde_json::Value::Null),
        None => unconnected_runtime(mcp_enabled),
    }
}

pub(super) async fn scm_list_mcp_servers(
    shared: &SharedState,
    work_cwd: &PathBuf,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let s = discovery::mcp_config::discover_mcp_servers(work_cwd).await;
    let statuses = shared.mcp_manager.status_map().await;
    let mcp_enabled = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .mcp_enabled;
    let servers: Vec<serde_json::Value> = s
        .iter()
        .map(|info| {
            // McpServerInfo serializes with `env` skipped, so secrets stay
            // out of the response; only the runtime status is added here.
            let mut v = serde_json::to_value(info).unwrap_or(serde_json::Value::Null);
            let runtime = server_runtime(statuses.get(&info.name), mcp_enabled);
            if let Some(obj) = v.as_object_mut() {
                obj.insert("runtime".to_string(), runtime);
            }
            v
        })
        .collect();
    let count = servers.len();
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(id, serde_json::json!({"servers": servers, "count": count}))
            .await,
    );
}

pub(super) async fn scm_mcp_refresh(
    shared: &SharedState,
    server: Option<String>,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let statuses = shared.mcp_manager.refresh(server.as_deref()).await;
    let servers: Vec<serde_json::Value> = statuses
        .iter()
        .map(|(name, st)| {
            serde_json::json!({"name": name, "runtime": serde_json::to_value(st).unwrap_or(serde_json::Value::Null)})
        })
        .collect();
    let count = servers.len();
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(id, serde_json::json!({"servers": servers, "count": count}))
            .await,
    );
}

/// True for `config.set` keys that affect the live MCP runtime (#1375).
/// Admission is case-insensitive, so matching must be too.
pub(super) fn is_mcp_config_key(key: &str) -> bool {
    key.to_lowercase().starts_with("mcp_")
}

/// Reconcile the live MCP runtime with the freshly discovered server set on
/// `config.reload` (#1333): start new servers, rebuild changed ones, stop
/// removed/disabled ones (withdrawing their tool buckets), and apply an
/// `mcp_enabled` flip. Returns the reconcile report so the caller can surface
/// specs that cannot be applied live in `non_reloadable_ignored`.
pub(super) async fn reconcile_mcp_runtime(
    shared: &SharedState,
    cfg: &kervan_core::config::KervanConfig,
    servers: Vec<kervan_core::discovery::mcp_config::McpServerInfo>,
) -> kervan_core::mcp::ReconcileReport {
    let report = shared
        .mcp_manager
        .reconcile(servers, kervan_core::mcp::McpLaunchConfig::from(cfg))
        .await;
    if !(report.started.is_empty()
        && report.restarted.is_empty()
        && report.stopped.is_empty()
        && report.skipped.is_empty())
    {
        kervan_core::log_lifecycle!(
            info,
            "[mcp] config reload reconciled: started={:?} restarted={:?} stopped={:?} skipped={:?} unchanged={}",
            report.started,
            report.restarted,
            report.stopped,
            report.skipped,
            report.unchanged.len()
        );
    }
    report
}

/// Discover + reconcile + fold in one call for `config.reload` (#1333): runs
/// the boot discovery scope filter, reconciles the live manager, and returns
/// the reload's `non_reloadable_ignored` list (config-level entries first).
pub(super) async fn reload_mcp_reconcile(
    shared: &SharedState,
    cfg: &kervan_core::config::KervanConfig,
    config_ignored: Vec<String>,
) -> Vec<String> {
    let servers =
        kervan_core::mcp::discover_scoped_servers(std::path::Path::new(&shared.workspace_cwd), cfg)
            .await;
    reconcile_for_reload(shared, cfg, servers, config_ignored).await
}

/// Reconcile the live manager with an explicit server set and fold the
/// report's non-reloadable specs into `config_ignored` (config entries stay
/// first). Split out of [`reload_mcp_reconcile`] so the merge that fills the
/// reload body is testable without discovering the developer's real
/// `~/.kervan/mcp.json` (#1333).
pub(super) async fn reconcile_for_reload(
    shared: &SharedState,
    cfg: &kervan_core::config::KervanConfig,
    servers: Vec<kervan_core::discovery::mcp_config::McpServerInfo>,
    config_ignored: Vec<String>,
) -> Vec<String> {
    let report = reconcile_mcp_runtime(shared, cfg, servers).await;
    merge_non_reloadable(config_ignored, &report)
}

/// Fold the MCP reconcile's non-reloadable entries into the reload's
/// `non_reloadable_ignored` list (#1333), keeping config-level entries first.
pub(super) fn merge_non_reloadable(
    mut config_ignored: Vec<String>,
    report: &kervan_core::mcp::ReconcileReport,
) -> Vec<String> {
    config_ignored.extend(report.non_reloadable_ignored.iter().cloned());
    config_ignored
}

/// Build the `config.reload` response body (`config` masked) carrying the
/// merged `non_reloadable_ignored` list when non-empty (#1333).
pub(super) fn reload_response(
    cfg: &kervan_core::config::KervanConfig,
    non_reloadable_ignored: Vec<String>,
) -> serde_json::Value {
    let mut config_json = serde_json::to_value(cfg).unwrap_or(serde_json::json!({}));
    super::system::mask_secret_values(&mut config_json);
    let mut resp = serde_json::json!({
        "success": true,
        "config": config_json,
    });
    if !non_reloadable_ignored.is_empty() {
        resp["non_reloadable_ignored"] = serde_json::to_value(&non_reloadable_ignored).unwrap();
    }
    resp
}

#[cfg(test)]
mod mcp_reload_tests;
