//! WebSocket upgrade admission: Host/Origin checks and token auth.
//!
//! Ported from `gateways/web/src/wsUpgrade.ts`. Query/Bearer/header/protocol
//! credentials carry the master token; only the cookie is a derived session
//! credential. Wrong-token guesses on the handshake reuse the throttled
//! rejection log so a storm collapses into one journal line (#1224).

use crate::auth_session::{AuthGate, CredentialKind};
use crate::origin::{is_host_header_allowed, is_origin_allowed};
use crate::rejection_log::{loggable, RejectionLog};
use crate::session_cookie::read_session_cookie;

pub const DEFAULT_MAX_CLIENTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeTokenKind {
    Master,
    Session,
}

/// Extract the credential with the gateway's precedence: an explicit master
/// token always wins over a cookie, and an empty query token falls through.
pub fn extract_upgrade_token(
    query_token: Option<&str>,
    authorization: Option<&str>,
    x_kervan_token: Option<&str>,
    websocket_protocol: Option<&str>,
    cookie: Option<&str>,
) -> (Option<String>, UpgradeTokenKind) {
    let master = |value: &str| (Some(value.to_owned()), UpgradeTokenKind::Master);
    if let Some(token) = query_token.filter(|value| !value.is_empty()) {
        return master(token);
    }
    if let Some(value) = authorization.and_then(|value| value.strip_prefix("Bearer ")) {
        let token = value.trim();
        if !token.is_empty() {
            return master(token);
        }
    }
    if let Some(token) = x_kervan_token.filter(|value| !value.is_empty()) {
        return master(token);
    }
    if let Some(token) = websocket_protocol.filter(|value| !value.is_empty()) {
        return master(token);
    }
    (read_session_cookie(cookie), UpgradeTokenKind::Session)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpgradeRejection {
    pub status: u16,
    pub body: &'static str,
    pub retry_after_seconds: Option<u64>,
}

impl UpgradeRejection {
    const HOST: Self = Self {
        status: 403,
        body: "Forbidden: Non-loopback Host header on a loopback bind.",
        retry_after_seconds: None,
    };
    const ORIGIN: Self = Self {
        status: 403,
        body: "Forbidden: Cross-origin WebSocket connections are not allowed.",
        retry_after_seconds: None,
    };
    const MALFORMED: Self = Self {
        status: 400,
        body: "Bad Request: Malformed request URL or Host header.",
        retry_after_seconds: None,
    };
    const UNAUTHORIZED: Self = Self {
        status: 401,
        body: "Unauthorized: Missing or invalid authentication token.",
        retry_after_seconds: None,
    };
    const THROTTLED: Self = Self {
        status: 429,
        body: "Too Many Requests: token attempts throttled. Retry later.",
        retry_after_seconds: Some(1),
    };
    pub const LIMIT: Self = Self {
        status: 429,
        body: "Too Many Requests: WebSocket connection limit reached.",
        retry_after_seconds: None,
    };
}

/// All handshake inputs, injected so tests need no HTTP server.
pub struct UpgradeRequest<'a> {
    pub host: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub bound_host: Option<&'a str>,
    pub url_valid: bool,
    pub query_token: Option<&'a str>,
    pub authorization: Option<&'a str>,
    pub x_kervan_token: Option<&'a str>,
    pub websocket_protocol: Option<&'a str>,
    pub cookie: Option<&'a str>,
    pub remote_address: Option<&'a str>,
    pub client_count: usize,
}

/// The single admission decision. `Ok(())` means the handshake may proceed.
pub fn admit_upgrade(
    request: &UpgradeRequest<'_>,
    gate: &AuthGate,
    rejection_log: Option<&RejectionLog>,
    max_clients: usize,
) -> Result<(), UpgradeRejection> {
    if !is_host_header_allowed(request.host, request.bound_host) {
        tracing::warn!("[web-auth] 403 Forbidden WebSocket upgrade (non-loopback Host)");
        return Err(UpgradeRejection::HOST);
    }
    if !is_origin_allowed(request.origin, request.host) {
        tracing::warn!("[web-auth] 403 Forbidden WebSocket upgrade (cross-origin)");
        return Err(UpgradeRejection::ORIGIN);
    }
    if !request.url_valid {
        return Err(UpgradeRejection::MALFORMED);
    }
    let (token, kind) = extract_upgrade_token(
        request.query_token,
        request.authorization,
        request.x_kervan_token,
        request.websocket_protocol,
        request.cookie,
    );
    let credential_kind = match kind {
        UpgradeTokenKind::Master => CredentialKind::Master,
        UpgradeTokenKind::Session => CredentialKind::Session,
    };
    let decision = gate.authorize(token.as_deref(), credential_kind, request.remote_address);
    if !decision.ok {
        let throttled = decision.status == Some(429);
        let address = loggable(request.remote_address.unwrap_or("unknown"), 40);
        let message = format!(
            "[web-auth] {} WebSocket upgrade refusal from {address}{}",
            decision.status.unwrap_or(401),
            if throttled { " (throttled)" } else { "" }
        );
        match rejection_log {
            Some(log) => log.log(&format!("upgrade@{address}"), &message),
            None => tracing::warn!("{message}"),
        }
        let mut rejection = if throttled {
            UpgradeRejection::THROTTLED
        } else {
            UpgradeRejection::UNAUTHORIZED
        };
        if throttled {
            rejection.retry_after_seconds =
                Some(decision.retry_after_ms.unwrap_or(0).div_ceil(1000));
        }
        return Err(rejection);
    }
    if request.client_count >= max_clients {
        return Err(UpgradeRejection::LIMIT);
    }
    Ok(())
}

/// Redact `?token=` / `&token=` before logging an authenticated upgrade URL.
pub fn redact_url(url: &str) -> String {
    let mut out = String::new();
    let mut rest = url;
    while let Some(index) = rest.find("token=") {
        if index == 0 || !matches!(rest.as_bytes()[index - 1], b'?' | b'&') {
            out.push_str(&rest[..index + 6]);
            rest = &rest[index + 6..];
            continue;
        }
        out.push_str(&rest[..index]);
        out.push_str("token=[REDACTED]");
        let after = &rest[index + 6..];
        let end = after.find('&').unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
#[path = "ws_upgrade_tests.rs"]
mod tests;
