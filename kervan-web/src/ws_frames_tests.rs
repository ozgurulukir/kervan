//! Tests for the wire-frame structs' app.js compatibility.

use super::{DataFrame, ErrorFrame, InitData, InitFrame, RpcResultFrame, StreamFrame};
use crate::session_turns::TurnOutcome;
use serde_json::{json, Value};

#[test]
fn init_frame_omits_unknown_turn_active_and_carries_null_outcome() {
    let frame = InitFrame::new(InitData::default(), "/work".to_owned(), 42);
    let value = serde_json::to_value(&frame).unwrap();
    assert_eq!(value["type"], "init");
    assert_eq!(value["cwd"], "/work");
    assert_eq!(value["daemon"]["pid"], 42);
    assert!(value["data"].get("turn_active").is_none());
    assert!(value["data"]["turn_outcome"].is_null());
}

#[test]
fn init_frame_flattens_daemon_fields_and_turn_state() {
    let mut data = InitData::default();
    data.daemon_fields
        .insert("session_id".to_owned(), json!("sess-web"));
    data.daemon_fields.insert("client_id".to_owned(), json!(1));
    data.turn_active = Some(true);
    data.turn_outcome = Some(TurnOutcome::Error);
    let value = serde_json::to_value(InitFrame::new(data, "/work".to_owned(), 1)).unwrap();
    assert_eq!(value["data"]["session_id"], "sess-web");
    assert_eq!(value["data"]["client_id"], 1);
    assert_eq!(value["data"]["turn_active"], true);
    assert_eq!(value["data"]["turn_outcome"], "error");
}

#[test]
fn rpc_result_frame_matches_the_panel_contract() {
    let value = serde_json::to_value(RpcResultFrame::new(
        "talkTail".to_owned(),
        json!({"count": 2}),
    ))
    .unwrap();
    assert_eq!(
        value,
        json!({"type": "rpcResult", "method": "talkTail", "data": {"count": 2}})
    );
}

#[test]
fn synthesized_stream_terminal_matches_the_client_error_handler() {
    let frame: Value = serde_json::from_str(&super::to_string(&StreamFrame::terminal(
        "orphan_turn_cap",
        "boom",
    )))
    .unwrap();
    assert_eq!(
        frame,
        json!({"type": "stream", "data": {"type": "error", "code": "orphan_turn_cap", "message": "boom"}})
    );
}

#[test]
fn error_and_data_frames_keep_their_type_tag() {
    let error = serde_json::to_value(ErrorFrame::new("denied")).unwrap();
    assert_eq!(error, json!({"type": "error", "message": "denied"}));
    let done = serde_json::to_value(DataFrame::new("submitDone", json!({"ok": true}))).unwrap();
    assert_eq!(done, json!({"type": "submitDone", "data": {"ok": true}}));
}
