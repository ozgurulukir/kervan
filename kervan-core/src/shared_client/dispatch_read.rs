// Request-side half of the shared RPC loop (split from dispatch.rs).
use super::*;
use kervan_core::ipc::protocol::{JsonRpcMessage, JsonRpcRequest, JSONRPC_INVALID_REQUEST};
use kervan_core::ipc::server::{IpcError, IpcReader};
use std::path::Path;

pub(crate) enum ReadOutcome {
    Request(JsonRpcRequest),
    Continue,
    Break,
}

/// Read the next JSON-RPC request, replying invalid-request to non-request frames.
pub(crate) async fn read_request(
    reader: &mut IpcReader,
    writer: WriterRef<'_>,
    session_id: &str,
    client_id: u64,
    work_cwd: &Path,
) -> ReadOutcome {
    let msg = {
        match reader.recv_message().await {
            Ok(msg) => msg,
            Err(IpcError::ConnectionClosed) => {
                kervan_core::log_lifecycle!(
                    info,
                    session_id = %session_id,
                    client_id = client_id,
                    cwd = %work_cwd.display(),
                    "Shared client {} disconnected",
                    client_id
                );
                return ReadOutcome::Break;
            }
            Err(e) => {
                kervan_core::log_lifecycle!(
                    warn,
                    session_id = %session_id,
                    client_id = client_id,
                    cwd = %work_cwd.display(),
                    "Shared client {} IPC error: {}",
                    client_id,
                    e
                );
                return ReadOutcome::Break;
            }
        }
    };

    // #457 finding 4: response/error/notification frames on the request
    // connection used to fall through with no reply and no log — a
    // client sending a notification-shaped request hung forever. They
    // are now answered with an invalid-request error (id null per
    // JSON-RPC) and logged.
    if !matches!(msg, JsonRpcMessage::Request(_)) {
        kervan_core::log_lifecycle!(
            info,
            session_id = %session_id,
            client_id = client_id,
            cwd = %work_cwd.display(),
            "Shared client {} sent a non-request frame; replying invalid-request",
            client_id
        );
        {
            let mut conn_guard = writer.lock().await;
            log_send(
                conn_guard
                    .send_error(
                        None,
                        JSONRPC_INVALID_REQUEST,
                        "Only JSON-RPC requests are accepted on this connection".into(),
                    )
                    .await,
            );
        }
        return ReadOutcome::Continue;
    }
    match msg {
        JsonRpcMessage::Request(req) => ReadOutcome::Request(req),
        _ => unreachable!("non-request frames are rejected above"),
    }
}
