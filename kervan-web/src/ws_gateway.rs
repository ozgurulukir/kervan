//! Live WebSocket route for the web gateway: authenticated upgrade,
//! allowlisted dispatch over the ported gates, and a 1012 drain on shutdown.
//!
//! The daemon data plane (IPC, trust, stream ownership, session turns) lives in
//! its own modules and is exercised in-process by `ws_protocol.rs`; this route
//! owns the browser-facing handshake and the frames the browser classifies.
//! No lock guard is held across an await.

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, ORIGIN, SEC_WEBSOCKET_PROTOCOL};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{Map, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::http_handlers::GatewayState;
use crate::session_cookie::percent_decode;
use crate::shutdown::Shutdown;
use crate::ws_dispatch::{handle_mailbox_action, handle_rpc_action};
use crate::ws_frames::{to_string, ErrorFrame, InitData, InitFrame};
use crate::ws_upgrade::{admit_upgrade, UpgradeRejection, UpgradeRequest, DEFAULT_MAX_CLIENTS};

pub const WS_PATH: &str = "/ws";
/// The browser treats 1012 as transient and reconnects (see `public/closeCodes.js`).
pub const RESTART_CLOSE_CODE: u16 = 1012;
pub const RESTART_REASON: &str = "gateway restarting";

/// Router fragment carrying the WebSocket route. Its state matches the HTTP
/// router (`Arc<GatewayState>`); the shutdown handle arrives as an extension.
pub fn ws_router() -> Router<Arc<GatewayState>> {
    Router::new().route(WS_PATH, get(upgrade_handler))
}

fn header<N: axum::http::header::AsHeaderName>(headers: &HeaderMap, name: N) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn query_token(uri: &Uri) -> Option<String> {
    uri.query().unwrap_or("").split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (percent_decode(key)? == "token").then(|| percent_decode(value).unwrap_or_default())
    })
}

fn refusal(rejection: UpgradeRejection) -> Response {
    let mut response = (
        StatusCode::from_u16(rejection.status).unwrap_or(StatusCode::UNAUTHORIZED),
        rejection.body,
    )
        .into_response();
    if let Some(seconds) = rejection.retry_after_seconds {
        response.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            axum::http::HeaderValue::from_str(&seconds.to_string()).expect("numeric seconds"),
        );
    }
    response
}

async fn upgrade_handler(
    State(state): State<Arc<GatewayState>>,
    Extension(shutdown): Extension<Shutdown>,
    Extension(connections): Extension<Arc<AtomicUsize>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let remote = peer.ip().to_string();
    let query = query_token(&uri);
    // One admission decision over the raw handshake inputs: Host/Origin first,
    // then the shared credential precedence and throttled gate in `admit_upgrade`.
    let request = UpgradeRequest {
        host: header(&headers, HOST),
        origin: header(&headers, ORIGIN),
        bound_host: state.bound_host.as_deref(),
        url_valid: true,
        query_token: query.as_deref(),
        authorization: header(&headers, AUTHORIZATION),
        x_kervan_token: header(&headers, "x-kervan-token"),
        websocket_protocol: header(&headers, SEC_WEBSOCKET_PROTOCOL),
        cookie: header(&headers, COOKIE),
        remote_address: Some(&remote),
        client_count: connections.load(Ordering::Relaxed),
    };
    match admit_upgrade(
        &request,
        &state.auth_gate,
        Some(&state.auth_log),
        DEFAULT_MAX_CLIENTS,
    ) {
        Err(rejection) => refusal(rejection),
        Ok(()) => {
            connections.fetch_add(1, Ordering::Relaxed);
            let slot = ConnectionSlot(connections);
            upgrade.on_upgrade(move |socket| serve_socket(socket, state, shutdown, slot))
        }
    }
}

/// Dispatch one text frame. Disallowed methods fail closed before any daemon
/// call; with no daemon connected, allowed methods get a contained error frame.
async fn dispatch_text(text: &str) -> String {
    // A Sync closure reference keeps the dispatch future Send for `on_upgrade`.
    let warn: &(dyn Fn(&str) + Sync) = &|message: &str| tracing::warn!("{message}");
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => return to_string(&ErrorFrame::new("malformed frame")),
    };
    let offline =
        |_name: &str, _params: Option<Value>| async { Err("daemon not connected".to_owned()) };
    match value
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "rpc" => {
            let method = value.get("method").cloned().unwrap_or(Value::Null);
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            handle_rpc_action(&method, &params, offline, &warn).await
        }
        "mailbox" => {
            let method = value.get("method").cloned().unwrap_or(Value::Null);
            handle_mailbox_action(&method, value.get("params"), offline, &warn).await
        }
        _ => to_string(&ErrorFrame::new("unsupported action")),
    }
}

/// Releases the admission slot when the socket task ends, on every exit path.
struct ConnectionSlot(Arc<AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn serve_socket(
    mut socket: WebSocket,
    _state: Arc<GatewayState>,
    mut shutdown: Shutdown,
    _slot: ConnectionSlot,
) {
    let cwd = std::env::current_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let init = InitFrame::new(
        InitData {
            daemon_fields: Map::new(),
            turn_active: None,
            turn_outcome: None,
        },
        cwd,
        0,
    );
    if socket
        .send(Message::Text(to_string(&init).into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            _ = shutdown.wait() => {
                let _ = socket.send(Message::Close(Some(CloseFrame {
                    code: RESTART_CLOSE_CODE,
                    reason: RESTART_REASON.into(),
                }))).await;
                break;
            }
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let frame = dispatch_text(text.as_ref()).await;
                    if socket.send(Message::Text(frame.into())).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Ping(data))) => {
                    if socket.send(Message::Pong(data)).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(_)) => break,
                _ => {}
            },
        }
    }
}

#[cfg(test)]
#[path = "ws_gateway_tests.rs"]
mod tests;
