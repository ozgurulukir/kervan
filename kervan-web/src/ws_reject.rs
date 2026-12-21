//! Post-handshake refusal close codes and the workspace admission decision.
//!
//! Ported from `gateways/web/src/wsReject.ts`. Every non-retryable refusal
//! carries a code the browser's `closeCodes.js` classifies on; operator-fixable
//! refusals are terminal so a parked tab stops hammering the gateway. The
//! human-readable error frame is sent first, then the classifiable close.

use crate::rejection_log::RejectionLog;
use crate::workspace_roots::{
    canonicalize_path, is_allowed_workspace, is_sensitive_workspace, kervan_state_root_opt,
    outside_roots_frame_message,
};
use crate::ws_frames::{to_string, ErrorFrame};
use std::path::{Path, PathBuf};

pub const CLOSE_SESSION_NOT_ALLOWED: u16 = 4401;
pub const CLOSE_WORKSPACE_NOT_ALLOWED: u16 = 4403;
pub const CLOSE_TRUST_DENIED: u16 = 4404;
pub const CLOSE_DAEMON_INCOMPATIBLE: u16 = 4405;
pub const CLOSE_QUIT: u16 = 1000;

pub const WORKSPACE_OUTSIDE_ROOTS_REASON: &str = "workspace-not-allowed:outside-roots";
pub const WORKSPACE_MISSING_REASON: &str = "workspace-not-allowed:missing";
pub const WORKSPACE_TRUST_CARD_REASON: &str = "workspace-not-allowed:trust-card";
pub const WORKSPACE_SENSITIVE_REASON: &str = "workspace-not-allowed:sensitive";
pub const QUIT_REASON: &str = "Quit requested";

/// The code and reason a socket is closed with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseIntent {
    pub code: u16,
    pub reason: String,
}

impl CloseIntent {
    pub fn new(code: u16, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
}

/// One refusal: the frame the browser reads, the code it classifies on, and
/// the line the operator greps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: u16,
    pub reason: &'static str,
    pub message: &'static str,
    pub log_message: &'static str,
}

impl Refusal {
    pub const SENSITIVE: Self = Self {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: WORKSPACE_SENSITIVE_REASON,
        message: "Workspace is a private directory; choose a normal project folder outside the Kervan state root.",
        log_message: "[web-auth] refused private or state directory as workspace",
    };
    pub const MISSING: Self = Self {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: WORKSPACE_MISSING_REASON,
        message: "Workspace path does not exist or cannot be resolved on the host.",
        log_message: "[web-auth] rejected workspace that does not exist or cannot be resolved",
    };
    pub const TRUST_CARD: Self = Self {
        code: CLOSE_WORKSPACE_NOT_ALLOWED,
        reason: WORKSPACE_TRUST_CARD_REASON,
        message: "Workspace is not validated by the gateway; no trust grant offered.",
        log_message: "[web-auth] refused trust card for an unvalidated workspace",
    };
    pub const SESSION: Self = Self {
        code: CLOSE_SESSION_NOT_ALLOWED,
        reason: "session-not-allowed",
        message: "Client-supplied session ids are not accepted; only the shared 'home' session may be requested.",
        log_message: "[web-auth] rejected client-supplied session id",
    };
    pub const DAEMON_INCOMPATIBLE: Self = Self {
        code: CLOSE_DAEMON_INCOMPATIBLE,
        reason: "daemon-incompatible",
        message: "Daemon did not issue a client id; connection refused. This gateway needs a daemon that supports per-client stream ownership.",
        log_message: "[web-auth] daemon initialize omitted client_id — refusing connection",
    };
}

/// Log a refusal under `key` (throttled), returning its error frame and close.
pub fn refuse(log: &RejectionLog, key: &str, refusal: Refusal) -> (String, CloseIntent) {
    log.log(key, refusal.log_message);
    (
        to_string(&ErrorFrame::new(refusal.message)),
        CloseIntent::new(refusal.code, refusal.reason),
    )
}

/// A trust denial adds only the code: the `trustDenied` frame already told the
/// browser, and without the code the tab re-handshakes every second (#779).
pub fn refuse_trust_denied(log: &RejectionLog, workspace: &str) -> CloseIntent {
    log.log(
        &format!("trust:{workspace}"),
        "[trust] workspace trust denied by the operator",
    );
    CloseIntent::new(CLOSE_TRUST_DENIED, "trust-denied")
}

/// Refuse a workspace outside the allowed roots. The close reason stays the
/// short constant (123-byte cap); the frame names the effective roots and never
/// echoes the client-supplied path (#941, #952).
pub fn outside_roots_refusal(
    log: &RejectionLog,
    requested: &str,
    allowed_roots: &[PathBuf],
) -> (String, CloseIntent) {
    log.log(
        &format!("cwd:{requested}"),
        "[web-auth] rejected workspace outside the allowed roots",
    );
    (
        to_string(&ErrorFrame::new(outside_roots_frame_message(allowed_roots))),
        CloseIntent::new(CLOSE_WORKSPACE_NOT_ALLOWED, WORKSPACE_OUTSIDE_ROOTS_REASON),
    )
}

/// The canonical path this connection may use, or the refusal to send.
///
/// One place decides *which* workspace refusal applies: an unresolvable path is
/// gone, a resolvable one outside the roots is forbidden, and a private one is
/// refused even inside them (#941). State-root resolution goes through
/// `brand_home` via `workspace_roots`.
pub fn admit_cwd(
    log: &RejectionLog,
    requested: &str,
    allowed_roots: &[PathBuf],
) -> Result<PathBuf, (String, CloseIntent)> {
    let Some(canonical) = canonicalize_path(Path::new(requested)) else {
        return Err(refuse(log, &format!("cwd:{requested}"), Refusal::MISSING));
    };
    let state_root = kervan_state_root_opt();
    if is_sensitive_workspace(&canonical, state_root.as_deref()) {
        return Err(refuse(log, &format!("cwd:{requested}"), Refusal::SENSITIVE));
    }
    if !is_allowed_workspace(&canonical, allowed_roots, state_root.as_deref()) {
        return Err(outside_roots_refusal(log, requested, allowed_roots));
    }
    Ok(canonical)
}

#[cfg(test)]
#[path = "ws_reject_tests.rs"]
mod tests;
