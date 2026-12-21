//! Workspace trust-card protocol ported from `gateways/web/src/trustCard.ts`.
//!
//! The daemon refuses `initialize` with a structured `workspace_untrusted`
//! error only when its trust gate is enabled. This module carries the two pure
//! decisions of the card flow: recognizing that structured deny, and parsing
//! the operator's choice with the SAFE DEFAULT (unknown/absent/malformed →
//! deny), plus building the card frame and the split-home diagnostic.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Structured `data` carried by the daemon's `workspace_untrusted` error.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct WorkspaceUntrustedData {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Recognize the structured deny; every other failure keeps the plain error path.
pub fn is_workspace_untrusted_error(error: &Value) -> Option<WorkspaceUntrustedData> {
    let data = error.get("data")?;
    if data.get("code").and_then(Value::as_str) != Some("workspace_untrusted") {
        return None;
    }
    serde_json::from_value(data.clone()).ok()
}

/// The outbound `trustCard` frame, built from the structured deny.
#[derive(Serialize)]
struct TrustCardFrame<'a> {
    #[serde(rename = "type")]
    frame_type: &'static str,
    data: TrustCardData<'a>,
}

#[derive(Serialize)]
struct TrustCardData<'a> {
    canonical_path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path_sha256: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remediation: Option<&'a str>,
    message: String,
    cwd: &'a str,
    session: &'a str,
}

/// Wire shape of the card that asks the operator to grant trust.
pub fn trust_card_frame(
    card: &WorkspaceUntrustedData,
    canonical_path: &str,
    cwd: &str,
    session: &str,
) -> String {
    let frame = TrustCardFrame {
        frame_type: "trustCard",
        data: TrustCardData {
            canonical_path,
            path_sha256: card.path_sha256.as_deref(),
            reason: card.reason.as_deref(),
            remediation: card.remediation.as_deref(),
            message: format!("Workspace trust is required for {canonical_path}."),
            cwd,
            session,
        },
    };
    serde_json::to_string(&frame).unwrap_or_default()
}

/// Operator choice on the trust card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustChoice {
    Full,
    ReadOnly,
    Deny,
}

impl TrustChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::ReadOnly => "read-only",
            Self::Deny => "deny",
        }
    }
}

/// Parse a browser `trustDecision`. `None` means "not a decision" (malformed
/// JSON and unrelated actions keep the card waiting). A well-formed decision
/// with an unknown choice resolves to `Deny` — never an accidental grant.
pub fn parse_trust_decision(raw: &str) -> Option<TrustChoice> {
    let msg: Value = serde_json::from_str(raw).ok()?;
    if msg.get("action").and_then(Value::as_str) != Some("trustDecision") {
        return None;
    }
    Some(match msg.get("choice").and_then(Value::as_str) {
        Some("full") => TrustChoice::Full,
        Some("read-only") => TrustChoice::ReadOnly,
        _ => TrustChoice::Deny,
    })
}

/// Sink for the split-home diagnostic (the gateway supplies a tracing logger).
pub trait Diagnostics {
    fn info(&mut self, message: &str);
    fn warn(&mut self, message: &str);
}

/// The `initialize` fields relevant to config alignment.
#[derive(Clone, Debug, Default)]
pub struct InitInfo {
    pub config_path: Option<String>,
    pub kervan_home: Option<String>,
}

fn normalize(path: &str, case_insensitive: bool) -> String {
    let mut s = path.trim_end_matches(['/', '\\']).replace('\\', "/");
    if case_insensitive {
        s = s.to_lowercase();
    }
    s
}

/// Log the daemon's config path and warn when the gateway and daemon resolved
/// different state roots (#938).
pub fn log_daemon_config_alignment(
    init: &InitInfo,
    gateway_home: Option<&str>,
    diag: &mut dyn Diagnostics,
    case_insensitive: bool,
) {
    if init.config_path.is_none() && init.kervan_home.is_none() {
        return;
    }
    if let Some(path) = &init.config_path {
        diag.info(&format!("[web] daemon config: {path}"));
    }
    let daemon_home = init.kervan_home.as_deref().or_else(|| {
        init.config_path
            .as_deref()
            .and_then(|p| Path::new(p).parent())
            .and_then(|p| p.to_str())
    });
    let (Some(daemon_home), Some(gateway_home)) = (daemon_home, gateway_home) else {
        return;
    };
    if normalize(daemon_home, case_insensitive) != normalize(gateway_home, case_insensitive) {
        diag.warn(&format!(
            "[web] split KERVAN_HOME detected: gateway uses {gateway_home}, daemon uses {daemon_home} (config: {}); trust/config edits in the user shell will not affect the daemon",
            init.config_path.as_deref().unwrap_or("unknown")
        ));
    }
}

/// Deduping wrapper: repeated identical `initialize` values log only once.
pub struct DaemonConfigLogger {
    last_key: Option<String>,
    case_insensitive: bool,
}

impl DaemonConfigLogger {
    pub fn new(case_insensitive: bool) -> Self {
        Self {
            last_key: None,
            case_insensitive,
        }
    }

    pub fn log(&mut self, init: &InitInfo, gateway_home: Option<&str>, diag: &mut dyn Diagnostics) {
        if init.config_path.is_none() && init.kervan_home.is_none() {
            return;
        }
        let key = format!(
            "{}|{}|{}",
            init.config_path.as_deref().unwrap_or(""),
            init.kervan_home.as_deref().unwrap_or(""),
            gateway_home.unwrap_or("")
        );
        if self.last_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.last_key = Some(key);
        log_daemon_config_alignment(init, gateway_home, diag, self.case_insensitive);
    }
}

#[cfg(test)]
#[path = "trust_card_tests.rs"]
mod tests;
