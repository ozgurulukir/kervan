//! HTTP handlers and composable middleware for the web gateway (#1230).
//!
//! Kept out of `server.rs` so the router wiring stays inside its length budget
//! and each gate is testable through an Axum router without a daemon.

use crate::auth_session::{self, AuthDecision, AuthGate, CredentialKind};
use crate::auth_throttle::AuthThrottle;
use crate::http_rejection::create_http_refusal;
use crate::rejection_log::{loggable, RejectionLog};
use crate::security_headers::SECURITY_HEADERS;
use crate::session_cookie::{self, percent_decode};
use crate::session_turns::SessionTurnRegistry;
use crate::static_serve::{self, StaticServe};
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, IF_NONE_MATCH};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use bytes::Bytes;
use std::net::SocketAddr;
use std::sync::Arc;

pub struct GatewayState {
    pub expected_token: Option<String>,
    pub bound_host: Option<String>,
    pub auth_gate: AuthGate,
    pub auth_log: Arc<RejectionLog>,
    pub static_log: Arc<RejectionLog>,
    pub static_serve: Arc<StaticServe>,
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub allowed_roots: Arc<Vec<std::path::PathBuf>>,
    pub turns: Arc<SessionTurnRegistry>,
}

impl GatewayState {
    pub fn new(
        expected_token: Option<String>,
        bound_host: Option<String>,
        public_dir: std::path::PathBuf,
    ) -> Self {
        Self::with_seams(
            expected_token,
            bound_host,
            public_dir,
            Arc::new(auth_session::now_ms),
            Arc::new(|message| tracing::warn!("{message}")),
        )
    }

    /// Hermetic seam: the throttle clock and the rejection-log sink are
    /// injected so tests can advance time and capture journal lines without
    /// sleeping or touching a real log or state root.
    pub fn with_seams(
        expected_token: Option<String>,
        bound_host: Option<String>,
        public_dir: std::path::PathBuf,
        now: Arc<dyn Fn() -> u64 + Send + Sync>,
        warn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        let token = expected_token.clone().unwrap_or_default();
        let throttle = Arc::new(AuthThrottle::with_clock(
            crate::auth_throttle::AuthThrottleOptions::default(),
            now.clone(),
        ));
        Self {
            expected_token,
            bound_host,
            auth_gate: AuthGate::with_clock(token, throttle, now.clone()),
            auth_log: Arc::new(RejectionLog::with_clock(
                warn.clone(),
                now.clone(),
                60_000,
                64,
            )),
            static_log: Arc::new(RejectionLog::with_clock(
                warn.clone(),
                now.clone(),
                60_000,
                64,
            )),
            static_serve: Arc::new(StaticServe::with_rejection_log(
                public_dir,
                Arc::new(RejectionLog::with_clock(warn, now.clone(), 60_000, 64)),
            )),
            now,
            allowed_roots: Arc::new(Vec::new()),
            turns: Arc::new(SessionTurnRegistry::default()),
        }
    }

    /// Install the resolved workspace allowlist for WebSocket admission.
    pub fn with_allowed_roots(mut self, roots: Vec<std::path::PathBuf>) -> Self {
        self.allowed_roots = Arc::new(roots);
        self
    }
}

/// Security headers on every response, including health and method refusals.
pub async fn security_headers_layer(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    for (name, value) in SECURITY_HEADERS {
        if response.headers().get(name).is_none() {
            response
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
    }
    response
}

fn response(status: u16, headers: Vec<(String, String)>, body: Option<Bytes>) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from(body.unwrap_or_default()))
        .unwrap_or_else(|_| {
            Response::builder()
                .status(500)
                .body(Body::empty())
                .expect("valid 500")
        })
}

fn host_allowed(state: &GatewayState, request: &Request) -> bool {
    let host = request
        .headers()
        .get(HOST)
        .and_then(|value| value.to_str().ok());
    state
        .bound_host
        .as_deref()
        .is_none_or(|bound| crate::origin::is_host_header_allowed(host, Some(bound)))
}

fn query_token(query: Option<&str>, name: &str) -> Option<String> {
    query.unwrap_or("").split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (percent_decode(key)? == name).then(|| percent_decode(value).unwrap_or_default())
    })
}

/// RFC 7235/6750 auth schemes are case-insensitive. An empty bearer token
/// counts as no token so the session-cookie fallback in `auth_probe` runs.
fn bearer(header: Option<&axum::http::HeaderValue>) -> Option<String> {
    const SCHEME: &str = "Bearer ";
    header
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value
                .get(..SCHEME.len())
                .filter(|scheme| scheme.eq_ignore_ascii_case(SCHEME))
                .map(|_| value[SCHEME.len()..].trim().to_owned())
        })
        .filter(|token| !token.is_empty())
}

fn refusal(
    state: &GatewayState,
    decision: &AuthDecision,
    surface: String,
    key: String,
    remote: &str,
) -> Response {
    let result = create_http_refusal(&state.auth_log, decision, &surface, &key, Some(remote));
    response(
        result.status,
        result.headers,
        Some(Bytes::from_static(result.body.as_bytes())),
    )
}

pub async fn auth_probe(
    State(state): State<Arc<GatewayState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    if !host_allowed(&state, &request) {
        return response(403, Vec::new(), Some(Bytes::from_static(b"Forbidden")));
    }
    let remote = peer.ip().to_string();
    let query = request.uri().query().map(str::to_owned);
    let query_token = query_token(query.as_deref(), "token");
    let header_token = bearer(request.headers().get(AUTHORIZATION));
    let cookie_token = request
        .headers()
        .get(COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| session_cookie::read_session_cookie(Some(value)));
    let decision = match state.expected_token.as_deref() {
        None => AuthDecision::ALLOWED,
        Some(_) => {
            let (provided, kind) = match (&query_token, &header_token) {
                (Some(token), _) => (Some(token.as_str()), CredentialKind::Master),
                (None, Some(token)) => (Some(token.as_str()), CredentialKind::Master),
                (None, None) => (cookie_token.as_deref(), CredentialKind::Session),
            };
            state.auth_gate.authorize(provided, kind, Some(&remote))
        }
    };
    if !decision.ok {
        return refusal(
            &state,
            &decision,
            "auth probe".to_owned(),
            format!("probe@{}", loggable(&remote, 40)),
            &remote,
        );
    }
    response(204, Vec::new(), None)
}

pub async fn entry_or_static(
    State(state): State<Arc<GatewayState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    if !host_allowed(&state, &request) {
        return response(403, Vec::new(), Some(Bytes::from_static(b"Forbidden")));
    }
    let raw_path = request.uri().path();
    let Some(pathname) = percent_decode(raw_path) else {
        return response(400, Vec::new(), Some(Bytes::from_static(b"Bad Request")));
    };
    let remote = peer.ip().to_string();
    let mut extra = Vec::new();
    if state.expected_token.is_some()
        && static_serve::resolves_to_entry_document(state.static_serve.root(), &pathname)
    {
        let query_token = query_token(request.uri().query(), "token");
        let cookie_token = request
            .headers()
            .get(COOKIE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| session_cookie::read_session_cookie(Some(value)));
        let (provided, kind) = match &query_token {
            Some(token) => (Some(token.as_str()), CredentialKind::Master),
            None => (cookie_token.as_deref(), CredentialKind::Session),
        };
        let decision = state.auth_gate.authorize(provided, kind, Some(&remote));
        if !decision.ok {
            let surface = format!("static request for {}", loggable(&pathname, 80));
            let key = format!(
                "entry@{}@{}",
                loggable(&pathname, 80),
                loggable(&remote, 40)
            );
            return refusal(&state, &decision, surface, key, &remote);
        }
        // Only a successful master-token entry load mints a credential; the
        // permanent master token is never placed in a cookie.
        if let Some(token) = &state.expected_token {
            if query_token.is_some() {
                let credential = auth_session::create_session_credential(
                    token,
                    (state.now)(),
                    auth_session::SESSION_TTL_MS,
                    &auth_session::random_hex(16),
                );
                let cookie = session_cookie::serialize_session_cookie(
                    &credential,
                    false,
                    session_cookie::SESSION_COOKIE_MAX_AGE_SECONDS,
                );
                extra.push(("Set-Cookie".to_owned(), cookie));
            }
        }
    }
    let accept_encoding = request
        .headers()
        .get("accept-encoding")
        .and_then(|value| value.to_str().ok());
    let if_none_match = request
        .headers()
        .get(IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok());
    let served = state
        .static_serve
        .serve(&pathname, accept_encoding, if_none_match, &extra)
        .await;
    response(served.status, served.headers, served.body)
}

#[cfg(test)]
#[path = "http_handlers_tests.rs"]
mod tests;
