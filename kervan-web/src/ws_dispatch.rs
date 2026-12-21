//! Testable RPC/mailbox dispatch gates for WebSocket actions.
//!
//! Ported from `gateways/web/src/wsDispatch.ts` plus the `rpc` / `mailbox`
//! action arms of the gateway message loop. Both actions rebuild params before
//! any IPC call; disallowed methods never reach the daemon. The IPC call is an
//! injected async closure so the gate can be tested without a daemon.

use crate::mailbox_api::{is_mailbox_method, sanitize_mailbox_params, MailboxMethod};
use crate::mailbox_response::normalize_mailbox_result;
use crate::rpc_allowlist::is_rpc_method_allowed;
use crate::rpc_params::sanitize_rpc_params;
use crate::ws_frames::{to_string, ErrorFrame, MailboxResultFrame, RpcResultFrame};
use serde_json::{json, Value};
use std::future::Future;

/// Strip control characters and bound a client-supplied method for logging.
pub fn sanitize_method_for_log(method: &Value) -> String {
    method
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|ch| ch.is_ascii_graphic() || *ch == ' ')
        .take(80)
        .collect()
}

/// Handle an `rpc` action. Returns the text frame to send to the browser.
pub async fn handle_rpc_action<F, Fut>(
    method: &Value,
    params: &Value,
    request: F,
    warn: &(dyn Fn(&str) + Sync),
) -> String
where
    F: FnOnce(&str, Option<Value>) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let Some(name) = method.as_str().filter(|name| is_rpc_method_allowed(name)) else {
        let rejected = sanitize_method_for_log(method);
        warn(&format!("[web-auth] rejected rpc method: {rejected}"));
        return to_string(&RpcResultFrame::new(
            rejected,
            json!({ "error": "Unsupported rpc method" }),
        ));
    };
    let sanitized = match sanitize_rpc_params(name, params) {
        Ok(sanitized) => sanitized,
        Err(error) => {
            warn(&format!("[web-auth] rejected rpc params: {error}"));
            return to_string(&RpcResultFrame::new(
                name.to_owned(),
                json!({ "error": error }),
            ));
        }
    };
    match request(name, sanitized).await {
        Ok(data) => to_string(&RpcResultFrame::new(name.to_owned(), data)),
        Err(error) => to_string(&ErrorFrame::new(error)),
    }
}

fn mailbox_frame(method: Value, data: Option<Value>, error: Option<String>) -> String {
    to_string(&MailboxResultFrame {
        frame_type: "mailboxResult",
        method,
        data,
        error,
    })
}

/// Handle a read-only `mailbox` action. A disallowed method or malformed param
/// fails closed; the daemon response is normalized before it reaches the page.
pub async fn handle_mailbox_action<F, Fut>(
    method: &Value,
    params: Option<&Value>,
    request: F,
    warn: &(dyn Fn(&str) + Sync),
) -> String
where
    F: FnOnce(&str, Option<Value>) -> Fut,
    Fut: Future<Output = Result<Value, String>>,
{
    let Some(name) = method.as_str().filter(|name| is_mailbox_method(name)) else {
        warn(&format!(
            "[web-auth] rejected mailbox method: {}",
            sanitize_method_for_log(method)
        ));
        return mailbox_frame(
            method.clone(),
            None,
            Some("Unsupported mailbox method".to_owned()),
        );
    };
    let parsed = MailboxMethod::parse(name).expect("checked by is_mailbox_method");
    let sanitized = match sanitize_mailbox_params(parsed, params) {
        Ok(sanitized) => sanitized,
        Err(error) => {
            warn(&format!("[web-auth] rejected mailbox params: {error}"));
            return mailbox_frame(method.clone(), None, Some(error));
        }
    };
    let data = match request(name, sanitized).await {
        Ok(data) => data,
        Err(error) => return to_string(&ErrorFrame::new(error)),
    };
    let mut warnings = Vec::new();
    let normalized = normalize_mailbox_result(parsed, &data, &mut warnings);
    for warning in warnings {
        warn(&warning);
    }
    let value = serde_json::to_value(normalized).unwrap_or(Value::Null);
    mailbox_frame(method.clone(), Some(value), None)
}

#[cfg(test)]
#[path = "ws_dispatch_tests.rs"]
mod tests;
