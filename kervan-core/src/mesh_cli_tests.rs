//! Unit tests for `mesh_cli` (#412, #898), sibling-split via `#[path]`
//! to keep `mesh_cli.rs` under its line-length allowlist.

use super::{
    classify_rpc_fallback, classify_rpc_fallback_direct, classify_rpc_message, has_yes_flag,
    parse_tier_flag, RpcCallError, RpcMessageVerdict, RpcOutcome,
};
use kervan_core::ipc::protocol::{
    JsonRpcErrorResponse, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest, JsonRpcResponse,
    RequestId, JSONRPC_INVALID_PARAMS,
};

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn rpc_fallback_allows_unreachable_and_rejects_daemon_errors() {
    let outcome = classify_rpc_fallback(
        Err(RpcCallError::Unreachable("connection refused".into())),
        "mesh status",
    )
    .expect("unreachable should fall back");
    match outcome {
        RpcOutcome::OfflineNote(n) => assert!(n.contains("falling back to local registry")),
        RpcOutcome::Online(_) => panic!("expected OfflineNote"),
    }

    let rejected = classify_rpc_fallback(
        Err(RpcCallError::Rejected("invalid peer id".into())),
        "mesh status",
    )
    .expect_err("daemon rejection must fail loud instead of falling back");
    assert!(rejected.contains("Daemon rejected mesh status: invalid peer id"));
}

/// #945 follow-up: `pair` falls back to a direct Noise XX handshake, not the
/// local registry, so its offline note must not claim otherwise.
#[test]
fn pair_fallback_note_names_the_direct_handshake() {
    let outcome = classify_rpc_fallback_direct(
        Err(RpcCallError::Unreachable("connection refused".into())),
        "pair",
    )
    .expect("unreachable should fall back");
    match outcome {
        RpcOutcome::OfflineNote(n) => {
            assert!(n.contains("direct peer handshake"), "{n}");
            assert!(!n.contains("local registry"), "{n}");
        }
        RpcOutcome::Online(_) => panic!("expected OfflineNote"),
    }
}

#[test]
fn space_form_tier_flag_takes_the_next_argument() {
    assert_eq!(
        parse_tier_flag(&args(&["approve", "pin-123", "--tier", "admin"])),
        Ok(Some("admin".to_string()))
    );
}

#[test]
fn equals_form_tier_flag_takes_the_inline_value() {
    assert_eq!(
        parse_tier_flag(&args(&["approve", "pin-123", "--tier=director"])),
        Ok(Some("director".to_string()))
    );
}

#[test]
fn absent_tier_flag_yields_none() {
    assert_eq!(parse_tier_flag(&args(&["peers"])), Ok(None));
    assert_eq!(parse_tier_flag(&args(&[])), Ok(None));
}

#[test]
fn trailing_tier_flag_without_a_value_is_an_error() {
    assert_eq!(
        parse_tier_flag(&args(&["peers", "--tier"])),
        Err("Missing argument for --tier".to_string())
    );
}

#[test]
fn duplicate_tier_flags_last_occurrence_wins() {
    assert_eq!(
        parse_tier_flag(&args(&[
            "approve",
            "pin-123",
            "--tier",
            "worker",
            "--tier=admin",
        ])),
        Ok(Some("admin".to_string()))
    );
    assert_eq!(
        parse_tier_flag(&args(&[
            "approve",
            "pin-123",
            "--tier=observer",
            "--tier",
            "worker",
        ])),
        Ok(Some("worker".to_string()))
    );
}

#[test]
fn empty_tier_flag_value_is_rejected() {
    assert_eq!(
        parse_tier_flag(&args(&["peers", "--tier="])),
        Err("Missing argument for --tier".to_string())
    );
    assert_eq!(
        parse_tier_flag(&args(&["peers", "--tier=worker", "--tier="])),
        Err("Missing argument for --tier".to_string())
    );
}

/// Issue #412: pairing confirmation is skipped only by an explicit
/// `--yes`/`-y`/`--force` flag — never by default.
#[test]
fn yes_flag_is_detected_in_all_forms() {
    assert!(has_yes_flag(&args(&["pair", "h:1", "--yes"])));
    assert!(has_yes_flag(&args(&["pair", "h:1", "-y"])));
    assert!(has_yes_flag(&args(&["pair", "h:1", "--force"])));
    assert!(!has_yes_flag(&args(&["pair", "h:1"])));
    assert!(!has_yes_flag(&args(&[])));
}

/// #946: the shared IPC connection can deliver cron/wake/stream broadcasts
/// before the reply to our request. Those frames are skipped, so a live
/// daemon's reply is never misread as a dead transport. `Unreachable` comes
/// only from `recv_message`'s I/O errors/EOF, not from frame classification.
#[test]
fn notification_before_matching_response_is_skipped_not_unreachable() {
    let id = RequestId::Number(2);
    let noise = [
        JsonRpcMessage::Notification(JsonRpcNotification::new(
            "cron_result",
            serde_json::json!({ "ok": true }),
        )),
        JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "meta_tool".to_string(),
            params: serde_json::json!({}),
            id: RequestId::Number(9),
        }),
        JsonRpcMessage::Response(JsonRpcResponse::success(
            RequestId::Number(99),
            serde_json::json!("another request's reply"),
        )),
    ];
    for frame in noise {
        assert_eq!(
            classify_rpc_message(frame, &id),
            RpcMessageVerdict::Skip,
            "unrelated frames must be skipped instead of failing the call"
        );
    }

    let reply = JsonRpcMessage::Response(JsonRpcResponse::success(
        RequestId::Number(2),
        serde_json::json!({ "discovered": [] }),
    ));
    match classify_rpc_message(reply, &id) {
        RpcMessageVerdict::Result(value) => {
            assert_eq!(value, serde_json::json!({ "discovered": [] }))
        }
        other => panic!("matching response must be a Result, got {other:?}"),
    }

    // A rejection with our id stays loud; it is never an offline fallback.
    let rejection = JsonRpcMessage::ErrorResponse(JsonRpcErrorResponse::new(
        Some(RequestId::Number(2)),
        JSONRPC_INVALID_PARAMS,
        "bad params".to_string(),
    ));
    assert_eq!(
        classify_rpc_message(rejection, &id),
        RpcMessageVerdict::Rejected("bad params".to_string())
    );
}
