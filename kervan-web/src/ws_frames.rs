//! Wire frames for the browser↔gateway WebSocket, as clean serde structs.
//!
//! Ported from the frame shapes built in `gateways/web/src/server.ts`,
//! `wsDispatch.ts`, `wsReject.ts`, `trustCard.ts` and `orphanTurn.ts`. Field
//! names and omission rules match `gateways/web/public/app.js` exactly; the
//! `TS` derives feed the generated UI bindings in `ui/src/protocol/generated.ts`
//! without reshaping the wire.

use crate::session_turns::TurnOutcome;
use serde::Serialize;
use serde_json::{Map, Value};
use ts_rs::TS;

/// `init` reply: daemon fields are flattened verbatim, then the authoritative
/// turn state. `turn_active` is omitted when unknown; `turn_outcome` is always
/// present (null when there is no carried outcome).
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct InitFrame {
    #[serde(rename = "type")]
    #[ts(type = "\"init\"")]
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

/// `InitData` flattens the daemon map into arbitrary sibling keys; ts-rs cannot
/// derive that index signature from `serde_json::Map`, so the shape is written
/// out explicitly to keep the generated frame type exact.
impl TS for InitData {
    type WithoutGenerics = Self;
    type OptionInnerType = Self;

    fn name(_: &ts_rs::Config) -> String {
        "InitData".to_owned()
    }

    fn inline(cfg: &ts_rs::Config) -> String {
        format!(
            "{{ [key: string]: unknown, turn_active?: boolean, turn_outcome: {} | null }}",
            <TurnOutcome as TS>::name(cfg)
        )
    }

    fn decl(cfg: &ts_rs::Config) -> String {
        format!("type {} = {};", Self::name(cfg), Self::inline(cfg))
    }

    fn decl_concrete(cfg: &ts_rs::Config) -> String {
        Self::decl(cfg)
    }

    fn visit_dependencies(visitor: &mut impl ts_rs::TypeVisitor) {
        visitor.visit::<TurnOutcome>();
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct DaemonInfo {
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct RpcResultFrame {
    #[serde(rename = "type")]
    #[ts(type = "\"rpcResult\"")]
    pub frame_type: &'static str,
    pub method: String,
    #[ts(type = "unknown")]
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

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct MailboxResultFrame {
    #[serde(rename = "type")]
    #[ts(type = "\"mailboxResult\"")]
    pub frame_type: &'static str,
    #[ts(type = "unknown")]
    pub method: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "unknown")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct StreamFrame {
    #[serde(rename = "type")]
    #[ts(type = "\"stream\"")]
    pub frame_type: &'static str,
    #[ts(type = "unknown")]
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

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct ErrorFrame {
    #[serde(rename = "type")]
    #[ts(type = "\"error\"")]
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
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct PermissionRequestData {
    #[serde(rename = "type")]
    #[ts(type = "\"permission_request\"")]
    pub event_type: &'static str,
    pub tool_use_id: String,
    pub tool_name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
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
