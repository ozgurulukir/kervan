//! Workspace trust card protocol (`trustCard.ts` port).
//!
//! The daemon refuses `initialize` with a structured `workspace_untrusted`
//! error only when its trust gate is enabled (shadow mode never blocks). This
//! module carries the pure decisions of the card flow so they are testable
//! without a daemon: recognizing the structured deny, building the card frame,
//! and parsing the operator's choice with a safe default of deny.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Structured `data` of the daemon's `workspace_untrusted` JSON-RPC error.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceUntrustedData {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Recognize the structured deny in an RPC error's `data` member. Every other
/// failure (including a malformed payload) is `None`.
pub fn is_workspace_untrusted_error(error_data: Option<&Value>) -> Option<WorkspaceUntrustedData> {
    let data = error_data?;
    if data.get("code").and_then(Value::as_str)? != "workspace_untrusted" {
        return None;
    }
    serde_json::from_value(data.clone()).ok()
}

/// Wire shape of the frame shown to the operator.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TrustCardData {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    pub message: String,
    pub cwd: String,
    pub session: String,
}

#[derive(Serialize)]
struct TrustCardFrame {
    #[serde(rename = "type")]
    kind: &'static str,
    data: TrustCardData,
}

/// Build the `{ "type": "trustCard", "data": ... }` frame from a structured
/// deny. The refused client path is never echoed; only the canonical path the
/// daemon reported is shown (#941).
pub fn trust_card_frame(
    card: &WorkspaceUntrustedData,
    canonical_path: &str,
    cwd: &str,
    session: &str,
) -> String {
    let data = TrustCardData {
        canonical_path: Some(canonical_path.to_owned()),
        path_sha256: card.path_sha256.clone(),
        reason: card.reason.clone(),
        remediation: card.remediation.clone(),
        message: format!("Workspace trust is required for {canonical_path}."),
        cwd: cwd.to_owned(),
        session: session.to_owned(),
    };
    serde_json::to_string(&TrustCardFrame {
        kind: "trustCard",
        data,
    })
    .expect("TrustCardData serializes to a string")
}

/// Operator choice on the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustChoice {
    Full,
    ReadOnly,
    Deny,
}

impl TrustChoice {
    /// The scope sent to `trust.add`; `Deny` never reaches that flow.
    pub fn scope(self) -> Option<&'static str> {
        match self {
            Self::Full => Some("full"),
            Self::ReadOnly => Some("read-only"),
            Self::Deny => None,
        }
    }
}

/// Parse a browser `trustDecision` message. `None` means "not a decision"
/// (bad JSON or an unrelated action). A well-formed decision with an unknown
/// choice resolves to `Deny` — never an accidental grant.
pub fn parse_trust_decision(raw: &str) -> Option<TrustChoice> {
    let message: Value = serde_json::from_str(raw).ok()?;
    if message.get("action").and_then(Value::as_str)? != "trustDecision" {
        return None;
    }
    Some(match message.get("choice").and_then(Value::as_str) {
        Some("full") => TrustChoice::Full,
        Some("read-only") => TrustChoice::ReadOnly,
        _ => TrustChoice::Deny,
    })
}

/// Normalize a home path for comparison: trailing separators trimmed and, on
/// Windows, case folded (the filesystem matches paths without case there).
pub fn normalized_home(path: &str, case_insensitive: bool) -> String {
    let mut normalized = path.replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if case_insensitive {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

/// Warn when the daemon's config/state root differs from the gateway's: trust
/// and config edits in the operator shell would not affect the daemon.
pub fn daemon_config_mismatch(
    config_path: Option<&str>,
    daemon_home: Option<&str>,
    gateway_home: Option<&str>,
    case_insensitive: bool,
) -> Option<String> {
    let home: String = match daemon_home {
        Some(value) => value.to_owned(),
        None => {
            let parent = config_path.and_then(|p| std::path::Path::new(p).parent())?;
            parent.to_string_lossy().to_string()
        }
    };
    let gateway = gateway_home?;
    if normalized_home(gateway, case_insensitive) == normalized_home(&home, case_insensitive) {
        return None;
    }
    Some(format!(
        "[web] split KERVAN_HOME detected: gateway uses {gateway}, daemon uses {home} \
         (config: {}); trust/config edits in the user shell will not affect the daemon",
        config_path.unwrap_or("unknown")
    ))
}

#[cfg(test)]
#[path = "trust_card_tests.rs"]
mod tests;
