//! Trust-card wait loop for a workspace the daemon refused to open.
//!
//! The daemon's structured `workspace_untrusted` deny closes the denied
//! connection. The browser sees one card and one decision: a grant runs
//! `initialize` then `trust.add` over a fresh connection; an explicit deny (or
//! an idle expiry) ends the tab terminally.

use crate::http_handlers::GatewayState;
use crate::ipc::IpcClient;
use crate::ipc_stream::RpcError;
use crate::trust_card::{
    is_workspace_untrusted_error, parse_trust_decision, trust_card_frame, TrustChoice,
    WorkspaceUntrustedData,
};
use crate::trust_grant::{
    grant_workspace_trust, trust_grant_remediation, GrantWorkspaceTrustOptions, TrustGrantScope,
};
use crate::workspace_roots::{canonicalize_path, is_allowed_workspace, kervan_state_root_opt};
use crate::ws_connection::{fail_init, send_refusal};
use crate::ws_reject::{refuse, Refusal};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

const TRUST_CARD_IDLE: Duration = Duration::from_secs(15 * 60);

pub(crate) struct TrustCard<'a> {
    pub card: &'a WorkspaceUntrustedData,
    pub canonical_path: &'a str,
    pub cwd: &'a str,
    pub session: &'a str,
    pub daemon_socket: &'a str,
}

async fn close_with(socket: &mut WebSocket, code: u16, reason: &str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// Show the card, wait for one operator decision and perform the grant.
pub(crate) async fn run(
    socket: &mut WebSocket,
    state: &crate::http_handlers::GatewayState,
    opts: TrustCard<'_>,
) {
    let card = trust_card_frame(opts.card, opts.canonical_path, opts.cwd, opts.session);
    if socket.send(Message::Text(card.into())).await.is_err() {
        return;
    }
    let deadline = tokio::time::Instant::now() + TRUST_CARD_IDLE;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            tracing::warn!("[trust] card idle timeout (session={})", opts.session);
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        let incoming = match tokio::time::timeout(remaining, socket.recv()).await {
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(_))) | Ok(None) | Err(_) => return,
        };
        let Message::Text(text) = incoming else {
            continue;
        };
        let Some(choice) = parse_trust_decision(text.as_str()) else {
            continue;
        };
        if choice == TrustChoice::Deny {
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "trustDenied", "data": { "session": opts.session } })
                        .to_string()
                        .into(),
                ))
                .await;
            let close = crate::ws_reject::refuse_trust_denied(&state.auth_log, opts.canonical_path);
            close_with(socket, close.code, &close.reason).await;
            return;
        }
        grant(
            socket,
            opts.daemon_socket,
            opts.canonical_path,
            opts.cwd,
            opts.session,
            choice,
        )
        .await;
        return;
    }
}

async fn grant(
    socket: &mut WebSocket,
    daemon_socket: &str,
    path: &str,
    cwd: &str,
    session: &str,
    choice: TrustChoice,
) {
    let Some(scope) = Option::<TrustGrantScope>::from(choice) else {
        return;
    };
    let result = match IpcClient::connect(Path::new(daemon_socket)).await {
        Ok(mut client) => {
            let opts = GrantWorkspaceTrustOptions {
                socket_path: Path::new(daemon_socket),
                path,
                scope,
                cwd,
            };
            grant_workspace_trust(&mut client, &opts).await
        }
        Err(error) => Err(error.to_string()),
    };
    match result {
        Ok(response) => {
            tracing::info!(
                "[trust] granted {} via web card (session={session}, path={path})",
                scope.as_str()
            );
            let data = json!({
                "scope": scope.as_str(),
                "entry": response.get("entry").cloned().unwrap_or(serde_json::Value::Null),
                "session": session,
            });
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "trustGranted", "data": data })
                        .to_string()
                        .into(),
                ))
                .await;
            close_with(socket, 1000, "").await;
        }
        Err(error) => {
            tracing::error!("[trust] trust.add failed: {error}");
            let data = json!({
                "session": session,
                "message": "Trust grant failed; see gateway log.",
                "remediation": trust_grant_remediation(path),
            });
            let _ = socket
                .send(Message::Text(
                    json!({ "type": "trustError", "data": data })
                        .to_string()
                        .into(),
                ))
                .await;
            close_with(socket, 1000, "").await;
        }
    }
}

pub(crate) struct TraceDiagnostics;
impl crate::trust_card::Diagnostics for TraceDiagnostics {
    fn info(&mut self, message: &str) {
        tracing::info!("{message}");
    }
    fn warn(&mut self, message: &str) {
        tracing::warn!("{message}");
    }
}

pub(crate) async fn handle_init_error(
    socket: &mut WebSocket,
    state: &GatewayState,
    daemon_socket: &str,
    ws_cwd: &str,
    shared_session: &str,
    error: RpcError,
) {
    if let Some(data) = error.data() {
        let error_object = json!({ "data": data });
        if let Some(card) = is_workspace_untrusted_error(&error_object) {
            let card_path = card
                .canonical_path
                .as_deref()
                .and_then(|path| canonicalize_path(Path::new(path)));
            let state_root = kervan_state_root_opt();
            let valid = card_path.as_ref().is_some_and(|path| {
                is_allowed_workspace(path, &state.allowed_roots, state_root.as_deref())
            });
            if !valid {
                let refused = card_path
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned())
                    .or_else(|| card.canonical_path.clone())
                    .unwrap_or_else(|| ws_cwd.to_owned());
                let (frame, close) = refuse(
                    &state.auth_log,
                    &format!("card:{refused}"),
                    Refusal::TRUST_CARD,
                );
                send_refusal(socket, frame, close).await;
                return;
            }
            let card_path_string = card_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default();
            tracing::warn!(
                "[trust] untrusted workspace (session={shared_session}, cwd={ws_cwd}): {card_path_string}"
            );
            run(
                socket,
                state,
                TrustCard {
                    card: &card,
                    canonical_path: &card_path_string,
                    cwd: ws_cwd,
                    session: shared_session,
                    daemon_socket,
                },
            )
            .await;
            return;
        }
    }
    tracing::error!("[web] IPC init failed: {error}");
    fail_init(socket, "Failed to connect to daemon; see gateway log.").await;
}
