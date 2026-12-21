//! Live WebSocket route for the web gateway: authenticated upgrade, the live
//! daemon bridge owned by `ws_connection`, and a 1012 drain on shutdown.
//!
//! `ws_connection` wires the daemon IPC session, session-turn registry,
//! SmartUI data/form channels, slash commands and trust card. No lock guard
//! is held across an await here.

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, Extension, State};
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, ORIGIN, SEC_WEBSOCKET_PROTOCOL};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::http_handlers::GatewayState;
use crate::session_cookie::percent_decode;
use crate::shutdown::Shutdown;
use crate::ws_upgrade::{admit_upgrade, UpgradeRejection, UpgradeRequest, DEFAULT_MAX_CLIENTS};

pub const WS_PATH: &str = "/ws";
/// The browser treats 1012 as transient and reconnects (see `ui/src/transport/closeCodes.ts`).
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
    // Origin-form target validation: an absolute-form URI bypassing the route
    // grammar reaches MALFORMED instead of being treated as `/ws`.
    let url_valid = uri.scheme().is_none() && uri.authority().is_none() && uri.path() == WS_PATH;
    let request = UpgradeRequest {
        host: header(&headers, HOST),
        origin: header(&headers, ORIGIN),
        bound_host: state.bound_host.as_deref(),
        url_valid,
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
            // Reserve the admission slot atomically so concurrent upgrades
            // cannot both pass the loaded-count check and overshoot the cap.
            let mut current = connections.load(Ordering::Acquire);
            loop {
                if current >= DEFAULT_MAX_CLIENTS {
                    return refusal(UpgradeRejection::LIMIT);
                }
                match connections.compare_exchange_weak(
                    current,
                    current + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(actual) => current = actual,
                }
            }
            let slot = ConnectionSlot(connections);
            upgrade.on_upgrade(move |socket| async move {
                let _slot = slot;
                crate::ws_connection::serve(socket, state, shutdown, uri).await;
            })
        }
    }
}

/// Releases the admission slot when the socket task ends, on every exit path.
struct ConnectionSlot(Arc<AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "ws_gateway_tests.rs"]
mod tests;
