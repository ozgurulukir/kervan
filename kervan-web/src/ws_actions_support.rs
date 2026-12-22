//! Submit-refusal framing and the busy-settle orphan watch for the web socket.

use crate::ipc_stream::RpcError;
use crate::orphan_turn::{
    spawn_orphan_watch, WatchDeps, BUSY_SETTLE_MESSAGES, ORPHAN_CAP_MS, ORPHAN_POLL_MS,
};
use crate::ws_conn::{probe_turn_state, Connection};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(crate) fn send_submit_rejected(conn: &Connection, error: &RpcError) {
    let busy = error.is_busy_refusal();
    let code = error.code();
    let message = if busy {
        "Another turn is already running in this session"
    } else if code.is_none() {
        "The gateway could not reach the daemon, so the submit never arrived"
    } else {
        "The submit was refused by the daemon"
    };
    let mut payload = json!({
        "type": "submitRejected",
        "message": message,
        "action": "submit",
        "busy": busy,
    });
    if let Some(code) = code {
        payload["code"] = json!(code);
    }
    conn.send_value(&payload);
}

pub(crate) fn arm_busy_settle(conn: &Connection) {
    let ipc = conn.ipc.clone();
    let sink = conn.sink.clone();
    let live = Arc::clone(&conn.live);
    let deps = WatchDeps {
        poll: move || {
            let ipc = ipc.clone();
            async move { probe_turn_state(&ipc).await.busy }
        },
        send: sink,
        is_live: move || live.load(Ordering::SeqCst),
        interval_ms: ORPHAN_POLL_MS,
        cap_ms: ORPHAN_CAP_MS,
        messages: BUSY_SETTLE_MESSAGES,
        stop: Arc::new(AtomicBool::new(false)),
    };
    conn.add_watch(spawn_orphan_watch(deps));
}

pub(crate) fn compact_error_message(error: &RpcError) -> String {
    match error {
        RpcError::Rpc { message, .. } if !message.trim().is_empty() => message.trim().to_owned(),
        RpcError::Timeout => "Compaction timed out".to_owned(),
        RpcError::Closed => "Connection to daemon closed during compaction".to_owned(),
        _ => "Compaction failed; see gateway log.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::compact_error_message;
    use crate::ipc_stream::RpcError;

    #[test]
    fn compact_error_message_preserves_rpc_reason() {
        let err = RpcError::Rpc {
            code: -32000,
            message: "Summary API returned an empty summary; history left untouched".to_owned(),
            data: None,
        };
        assert_eq!(
            compact_error_message(&err),
            "Summary API returned an empty summary; history left untouched"
        );
    }

    #[test]
    fn compact_error_message_sanitizes_transport_details() {
        assert_eq!(
            compact_error_message(&RpcError::Transport("broken pipe /run/secret".to_owned())),
            "Compaction failed; see gateway log."
        );
        assert_eq!(
            compact_error_message(&RpcError::Timeout),
            "Compaction timed out"
        );
        assert_eq!(
            compact_error_message(&RpcError::Closed),
            "Connection to daemon closed during compaction"
        );
    }
}
