//! Shared-client reply contract (#1193): parse failures get distinct JSON-RPC
//! codes and every send we used to discard gets a daemon log line.
#[cfg(test)]
#[path = "rpc_errors_tests.rs"]
mod tests;

use super::WriterRef;
use kervan_core::ipc::protocol::{RequestId, JSONRPC_INVALID_PARAMS, JSONRPC_METHOD_NOT_FOUND};
use kervan_core::ipc::router::RouterError;

/// Map a parse failure to its wire code and client-facing message.
///
/// Serde's detail is logged here, never sent: #457 keeps Rust field names and
/// type names out of the wire contract while operators still get the cause.
pub(super) fn parse_failure(error: &RouterError) -> (i32, String) {
    match error {
        RouterError::UnknownMethod(method) => (
            JSONRPC_METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        ),
        RouterError::InvalidParams(detail) => {
            kervan_core::log_lifecycle!(
                warn,
                serde_detail = %detail,
                "shared RPC invalid params"
            );
            (JSONRPC_INVALID_PARAMS, "Invalid params".to_string())
        }
    }
}

pub(super) async fn send_parse_failure(writer: WriterRef<'_>, id: RequestId, error: &RouterError) {
    let (code, message) = parse_failure(error);
    let mut conn_guard = writer.lock().await;
    report_send(
        "rpc parse failure",
        conn_guard.send_error(Some(id), code, message).await,
    );
}

/// Log a reply that could not be delivered instead of discarding the I/O error.
/// No retry: a closed IPC connection has no route back to the caller.
pub(super) fn report_send(context: &str, result: std::io::Result<()>) {
    if let Err(error) = result {
        kervan_core::log_lifecycle!(warn, "shared RPC send failed ({context}): {error}");
    }
}

/// Terminal reply for a drained turn, kept here so `session.rs` cannot grow
/// past its length ratchet while gaining send-failure logging.
pub(super) async fn send_turn_terminal(
    writer: WriterRef<'_>,
    id: RequestId,
    terminal_error: Option<(String, String)>,
) {
    let mut conn_guard = writer.lock().await;
    let result = match terminal_error {
        Some((code, message)) => {
            conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "status": "error",
                        "error": {"code": code, "message": message}
                    }),
                )
                .await
        }
        None => {
            conn_guard
                .send_response(id, serde_json::json!({"status": "complete"}))
                .await
        }
    };
    report_send("turn terminal reply", result);
}

/// Reply helpers keep `session.rs` inside its length ratchet while preserving
/// send-failure logging on every path (#1193).
pub(super) async fn send_reply(writer: WriterRef<'_>, id: RequestId, value: serde_json::Value) {
    let mut conn_guard = writer.lock().await;
    report_send("session reply", conn_guard.send_response(id, value).await);
}

pub(super) async fn send_error_reply(
    writer: WriterRef<'_>,
    id: RequestId,
    code: i32,
    message: impl Into<String>,
) {
    let mut conn_guard = writer.lock().await;
    report_send(
        "session reply",
        conn_guard.send_error(Some(id), code, message.into()).await,
    );
}

/// Short alias for handlers that only need one context-free send-site log.
pub(super) fn log_send(result: std::io::Result<()>) {
    report_send("shared RPC send", result);
}
