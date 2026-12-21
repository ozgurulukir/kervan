//! Wire frames for the browser↔gateway WebSocket, as clean serde structs.
//!
//! Ported from the frame shapes built in `gateways/web/src/server.ts`,
//! `wsDispatch.ts`, `wsReject.ts`, `trustCard.ts` and `orphanTurn.ts`. Field
//! names and omission rules match `gateways/web/public/app.js` exactly; the
//! structs carry only serde derives so a later wave can add `ts-rs` export
//! without reshaping the wire.

use crate::session_turns::TurnOutcome;
use serde::Serialize;
use serde_json::{Map, Value};

/// `init` reply: daemon fields are flattened verbatim, then the authoritative
/// turn state. `turn_active` is omitted when unknown; `turn_outcome` is always
/// present (null when there is no carried outcome).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InitFrame {
    #[serde(rename = "type")]
    pub frame_type: &'static str,
    pub data: InitData,
    pub cwd: String,
    pub daemon: DaemonInfo,
}

impl InitFrame {
    pub fn new(data: InitData, cwd: String, daemon_pid: u32) -> Self {
        Self {
            frame_type: "init",
            data,
            cwd,
            daemon: DaemonInfo { pid: daemon_pid },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct InitData {
    #[serde(flatten)]
    pub daemon_fields: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_active: Option<bool>,
    pub turn_outcome: Option<TurnOutcome>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DaemonInfo {
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RpcResultFrame {
    #[serde(rename = "type")]
    pub frame_type: &'static str,
    pub method: String,
    pub data: Value,
}

impl RpcResultFrame {
    pub fn new(method: String, data: Value) -> Self {
        Self {
            frame_type: "rpcResult",
            method,
            data,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MailboxResultFrame {
    #[serde(rename = "type")]
    pub frame_type: &'static str,
    pub method: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StreamFrame {
    #[serde(rename = "type")]
    pub frame_type: &'static str,
    pub data: Value,
}

impl StreamFrame {
    /// The synthesized terminal an orphan or detached-cap watch sends.
    pub fn terminal(code: &str, message: &str) -> Self {
        Self {
            frame_type: "stream",
            data: serde_json::json!({ "type": "error", "code": code, "message": message }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ErrorFrame {
    #[serde(rename = "type")]
    pub frame_type: &'static str,
    pub message: String,
}

impl ErrorFrame {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            frame_type: "error",
            message: message.into(),
        }
    }
}

/// A daemon `permission_request` arrives inside a `stream` frame as data.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PermissionRequestData {
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub tool_use_id: String,
    pub tool_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DataFrame<T> {
    #[serde(rename = "type")]
    pub frame_type: &'static str,
    pub data: T,
}

impl<T> DataFrame<T> {
    pub fn new(frame_type: &'static str, data: T) -> Self {
        Self { frame_type, data }
    }
}

/// Encode any frame to the text the WebSocket channel carries.
pub fn to_string<T: Serialize>(frame: &T) -> String {
    serde_json::to_string(frame).unwrap_or_default()
}

#[cfg(test)]
#[path = "ws_frames_tests.rs"]
mod tests;
