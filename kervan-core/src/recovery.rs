//! Pre-`initialize` recovery RPCs (#370).
//!
//! The workspace trust gate refuses a client's `initialize` when the
//! client-supplied cwd is untrusted — including the "workspace moved" case,
//! where the registry key (SHA-256 of the canonical git toplevel) went stale
//! because the repo was renamed or relocated. Until #370 the only command that
//! makes a fresh `kervan trust add` visible to an already-running daemon
//! (`config.reload`) was reachable solely from inside an open session, which
//! the same gate refuses: the operator was locked out of the remedy and only a
//! daemon restart cleared it.
//!
//! This module is the daemon-side half of the fix — a deliberately tiny
//! allowlist of RPCs served **before** the handshake. Membership rule, applied
//! to each entry in review:
//!
//!   * opens no session and evaluates no workspace, and
//!   * touches daemon-wide state only (global config / trust registry),
//!
//! so serving it cannot confer anything on the refused workspace, and it
//! cannot be used to reach workspace state (tool calls, file reads, prompts,
//! project switches) without passing the gate. The list is server-side by
//! construction: a client cannot widen it, and the gate's decision function is
//! untouched — anything that opens a session still needs `initialize` and is
//! still refused.

use kervan_core::ipc::protocol::{RequestId, JSONRPC_INVALID_PARAMS};
use kervan_core::ipc::router::ClientMethod;
use kervan_core::ipc::server::IpcConnection;

use crate::SharedState;

/// Every RPC reachable before `initialize`. The enum exists so a future entry
/// has to be added deliberately (rationale + router variant) rather than by
/// widening a name list. Today: `config.reload` (the trust-gate remedy) and
/// `health` (daemon-wide aggregate counts, no workspace data).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryRpc {
    /// `config.reload` — re-reads the GLOBAL config file into the daemon's
    /// live state, including `trust_gate.trusted_workspaces`. Opens no
    /// session, reads no workspace file, grants nothing by itself: it is
    /// exactly the step that makes `kervan trust add '<path>'` visible to a
    /// running daemon without a restart.
    ConfigReload,
    /// `health` — daemon-wide counts and state (uptime, version, live sessions,
    /// attached clients, retention counters, and the newest crash artifact's
    /// scrubbed first line, #807). Opens no session and reads no workspace
    /// file, and it carries no per-session cwd/model, so answering it before
    /// the gate confers nothing on an untrusted workspace; the crash summary is
    /// this uid's own state root, already scrubbed and truncated to one line by
    /// `engine::crash_report`.
    Health,
}

impl RecoveryRpc {
    /// Map a parsed client method onto an allowlist entry. `None` for every
    /// method that opens a session or touches workspace state — those keep
    /// requiring `initialize` and therefore keep passing the trust gate.
    pub fn from_method(method: &ClientMethod) -> Option<Self> {
        match method {
            ClientMethod::ConfigReload => Some(RecoveryRpc::ConfigReload),
            ClientMethod::Health => Some(RecoveryRpc::Health),
            _ => None,
        }
    }
}

/// Serve one allowlisted recovery RPC on a connection that has not completed
/// `initialize`. Errors are reported to the client as JSON-RPC errors; the
/// caller decides whether to keep waiting for the handshake.
pub async fn serve(
    conn: &mut IpcConnection,
    shared: &SharedState,
    rpc: RecoveryRpc,
    id: RequestId,
) {
    match rpc {
        RecoveryRpc::ConfigReload => {
            match crate::shared_client::system::reload_config(shared).await {
                Ok(result) => {
                    let _ = conn.send_response(id, result).await;
                }
                Err(message) => {
                    let _ = conn
                        .send_error(Some(id), JSONRPC_INVALID_PARAMS, message)
                        .await;
                }
            }
        }
        RecoveryRpc::Health => {
            let payload = crate::shared_client::sessions::health_reply(shared).await;
            let _ = conn.send_response(id, payload).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kervan_core::ipc::protocol::JsonRpcRequest;
    use kervan_core::ipc::router::parse_client_method;

    fn parse(method: &str, params: serde_json::Value) -> ClientMethod {
        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params,
            id: RequestId::Number(1),
        };
        parse_client_method(&req).expect("method parses")
    }

    #[test]
    fn config_reload_is_served_before_initialize() {
        let method = parse("config.reload", serde_json::json!({}));
        assert_eq!(
            RecoveryRpc::from_method(&method),
            Some(RecoveryRpc::ConfigReload),
            "config.reload is the documented recovery entry"
        );
    }

    #[test]
    fn health_is_served_before_initialize() {
        let method = parse("health", serde_json::json!({}));
        assert_eq!(
            RecoveryRpc::from_method(&method),
            Some(RecoveryRpc::Health),
            "health reports daemon-wide counts and opens no session"
        );
    }

    #[test]
    fn sessions_list_stays_behind_initialize() {
        // `sessionsList` carries per-session cwd/model — workspace data — so
        // it must never join the pre-handshake allowlist (#776/#777).
        let method = parse("sessionsList", serde_json::json!({}));
        assert!(RecoveryRpc::from_method(&method).is_none());
    }

    /// The exemption must stay exactly one method deep: anything that opens a
    /// session, submits work, switches the workspace, or reads/writes
    /// workspace state still requires `initialize` and is therefore still
    /// refused for an untrusted workspace.
    #[test]
    fn session_and_workspace_methods_stay_gated() {
        let gated: Vec<(&str, serde_json::Value)> = vec![
            (
                "initialize",
                serde_json::json!({ "cwd": "/tmp/ws", "settings": {} }),
            ),
            (
                "submitMessage",
                serde_json::json!({ "prompt": "hi", "uuid": "abc" }),
            ),
            ("listTools", serde_json::json!({})),
            ("listSkills", serde_json::json!({})),
            ("gitStatus", serde_json::json!({})),
            (
                "config.set",
                serde_json::json!({ "key": "model", "value": "x", "confirm": false }),
            ),
            (
                "trust.add",
                serde_json::json!({ "path": "/tmp/ws", "scope": "full", "via": "cli" }),
            ),
        ];
        for (name, params) in gated {
            let method = parse(name, params);
            assert!(
                RecoveryRpc::from_method(&method).is_none(),
                "'{name}' must stay behind initialize (i.e. gated)"
            );
        }
    }

    /// `config.show` returns the daemon's whole live config; it is
    /// workspace-independent too, but it is deliberately NOT part of the
    /// recovery path — the allowlist stays at the two documented entries.
    #[test]
    fn only_the_documented_recovery_methods_are_exempt() {
        let method = parse("config.show", serde_json::json!({}));
        assert!(RecoveryRpc::from_method(&method).is_none());
    }
}
