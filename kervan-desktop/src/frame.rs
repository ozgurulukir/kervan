//! Outbound frame classification for the desktop bridge (#1240): one pure
//! function decides whether a webview frame becomes a JSON-RPC request
//! (carries an `id`) or a notification, and rejects anything else loudly.

use kervan_core::ipc::protocol::RequestId;
use serde_json::Value;

/// One outbound webview frame, classified for the JSON-RPC writer.
#[derive(Clone, Debug, PartialEq)]
pub enum OutboundFrame {
    Request {
        method: String,
        params: Value,
        id: RequestId,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Classify a webview frame: a string `method` is required; an `id` member
/// (number or string) makes it a request, its absence a notification.
pub fn classify_frame(frame: &Value) -> Result<OutboundFrame, String> {
    let object = frame.as_object().ok_or_else(|| {
        "Cannot send frame because it is not a JSON object. To fix, send a JSON-RPC frame with a string `method`."
            .to_string()
    })?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "Cannot send frame because it has no string `method`. To fix, send a JSON-RPC frame with a string `method`."
                .to_string()
        })?
        .to_owned();
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match object.get("id") {
        None | Some(Value::Null) => Ok(OutboundFrame::Notification { method, params }),
        Some(Value::Number(number)) => number.as_i64().map_or_else(
            || {
                Err("Cannot send frame because its `id` number is not an i64. To fix, use an integer or string `id`."
                    .to_string())
            },
            |n| {
                Ok(OutboundFrame::Request {
                    method,
                    params,
                    id: RequestId::Number(n),
                })
            },
        ),
        Some(Value::String(id)) => Ok(OutboundFrame::Request {
            method,
            params,
            id: RequestId::String(id.clone()),
        }),
        Some(_) => Err(
            "Cannot send frame because its `id` is neither number nor string. To fix, use an integer or string `id`."
                .to_string(),
        ),
    }
}
