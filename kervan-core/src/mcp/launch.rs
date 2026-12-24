//! Slot construction shared by boot (`start_all`) and the live-reload
//! reconciler (`reconcile`), #1333.
//!
//! Keeping the validation (`skip_reason`) and the supervisor spawn
//! (`spawn_slot`) in one place is what makes boot and `config reload`
//! agree on which specs spawn and how a slot is wired.

use std::sync::Arc;

use tokio::sync::watch;

use crate::discovery::mcp_config::McpServerInfo;

use super::manager::{
    supervise, ConnectionManager, McpLaunchConfig, ServerRuntimeState, ServerSlot, SlotInner,
};

/// Why a spec can never spawn — disabled, unsupported transport, or a missing
/// command/url — or `None` when the slot should connect. Shared by boot
/// `start_all` and live-reload `reconcile` (#1333). Filtering happens here
/// (not in discovery) because sse/http entries legitimately lack `command`
/// and discovery must still list them.
pub(super) fn skip_reason(spec: &McpServerInfo) -> Option<String> {
    if spec.disabled {
        Some("disabled".to_string())
    } else if spec.server_type == "stdio" {
        if spec.command.as_ref().map(String::is_empty).unwrap_or(true) {
            Some("stdio server missing command".to_string())
        } else {
            None
        }
    } else if matches!(spec.server_type.as_str(), "http" | "sse") {
        let ok_url = spec
            .url
            .as_deref()
            .map(|u| u.starts_with("http://") || u.starts_with("https://"))
            .unwrap_or(false);
        if ok_url {
            None
        } else {
            Some(format!("{} server missing http(s) url", spec.server_type))
        }
    } else {
        Some(format!("transport '{}' not supported", spec.server_type))
    }
}

/// Build one slot and spawn its supervisor (no readiness await). The task
/// handle is kept on the slot so `reconcile` can stop it (#1333).
pub(super) fn spawn_slot(
    manager: &Arc<ConnectionManager>,
    spec: McpServerInfo,
    cfg: &McpLaunchConfig,
) -> Arc<ServerSlot> {
    let reason = skip_reason(&spec);
    let (boot_tx, boot_rx) = watch::channel(false);
    let (refresh_kick_tx, refresh_kick_rx) = watch::channel(0u64);
    let (reconnect_kick_tx, reconnect_kick_rx) = watch::channel(0u64);
    let slot = Arc::new(ServerSlot {
        spec,
        cfg: cfg.clone(),
        task: std::sync::Mutex::new(None),
        stopped: std::sync::atomic::AtomicBool::new(false),
        inner: std::sync::Mutex::new(SlotInner {
            state: match reason {
                Some(_) => ServerRuntimeState::Skipped,
                None => ServerRuntimeState::Connecting,
            },
            tool_defs: Vec::new(),
            restarts: 0,
            reason,
            client: None,
        }),
        boot_settled: boot_rx,
        refresh_kick_tx,
        refresh_kick_rx,
        reconnect_kick_tx,
        reconnect_kick_rx,
    });
    if slot.lock_inner().state == ServerRuntimeState::Connecting {
        let handle = tokio::spawn(supervise(
            Arc::clone(manager),
            Arc::clone(&slot),
            boot_tx,
            manager.tool_health.clone(),
        ));
        *slot.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    } else {
        let _ = boot_tx.send(true);
    }
    slot
}
