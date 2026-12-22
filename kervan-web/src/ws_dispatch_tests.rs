//! Tests for the RPC and mailbox dispatch gates.

use super::{handle_mailbox_action, handle_rpc_action, sanitize_method_for_log};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

type WarnLog = (
    Arc<std::sync::Mutex<Vec<String>>>,
    Arc<dyn Fn(&str) + Send + Sync>,
);

fn warnings() -> WarnLog {
    let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    (
        lines,
        Arc::new(move |line: &str| sink.lock().unwrap().push(line.to_owned())),
    )
}

#[test]
fn method_log_sanitizes_control_characters_and_bounds_length() {
    assert_eq!(sanitize_method_for_log(&json!("a\nb")), "ab");
    assert_eq!(sanitize_method_for_log(&Value::Null), "");
    assert_eq!(sanitize_method_for_log(&json!("x".repeat(200))).len(), 80);
}

#[tokio::test]
async fn disallowed_and_malformed_rpc_calls_never_reach_ipc() {
    let called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&called);
    let (lines, warn) = warnings();
    let frame = handle_rpc_action(
        &json!("config.reload"),
        &json!({}),
        |_, _| {
            let flag = Arc::clone(&flag);
            async move {
                flag.store(true, Ordering::SeqCst);
                Ok(json!(1))
            }
        },
        warn.as_ref(),
    )
    .await;
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(value["type"], "rpcResult");
    assert_eq!(value["data"]["error"], "Unsupported rpc method");
    assert!(!called.load(Ordering::SeqCst));
    assert!(lines.lock().unwrap()[0].contains("rejected rpc method"));

    let (_, warn) = warnings();
    let frame = handle_rpc_action(
        &json!("switchModel"),
        &json!({}),
        |_, _| {
            let flag = Arc::clone(&flag);
            async move {
                flag.store(true, Ordering::SeqCst);
                Ok(json!(1))
            }
        },
        warn.as_ref(),
    )
    .await;
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert!(value["data"]["error"]
        .as_str()
        .unwrap()
        .contains("'model' is required"));
    assert!(!called.load(Ordering::SeqCst));
}

#[tokio::test]
async fn allowed_rpc_forwards_rebuilt_params_and_result() {
    let (_, warn) = warnings();
    let frame = handle_rpc_action(
        &json!("switchModel"),
        &json!({ "model": "m", "api_key": "forged" }),
        |method, params| {
            let method = method.to_owned();
            async move {
                assert_eq!(method, "switchModel");
                assert_eq!(params, Some(json!({ "model": "m" })));
                Ok(json!({ "ok": true }))
            }
        },
        warn.as_ref(),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&frame).unwrap(),
        json!({"type": "rpcResult", "method": "switchModel", "data": {"ok": true}})
    );

    let (_, warn) = warnings();
    let frame = handle_rpc_action(
        &json!("teamList"),
        &json!({ "smuggled": true }),
        |_, params| async move {
            assert_eq!(params, None, "unit variant forwards no params");
            Ok(json!([]))
        },
        warn.as_ref(),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&frame).unwrap()["method"],
        "teamList"
    );
}

#[tokio::test]
async fn mailbox_fail_closed_and_normalizes_valid_responses() {
    let called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&called);
    let (_, warn) = warnings();
    let frame = handle_mailbox_action(
        &json!("mailbox.send"),
        None,
        |_, _| {
            let flag = Arc::clone(&flag);
            async move {
                flag.store(true, Ordering::SeqCst);
                Ok(json!(1))
            }
        },
        warn.as_ref(),
    )
    .await;
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(value["type"], "mailboxResult");
    assert_eq!(value["error"], "Unsupported mailbox method");
    assert!(!called.load(Ordering::SeqCst));

    let (_, warn) = warnings();
    let frame = handle_mailbox_action(
        &json!("mailbox.list"),
        None,
        |method, params| {
            let method = method.to_owned();
            async move {
                assert_eq!(method, "mailbox.list");
                assert_eq!(params, None);
                Ok(json!({"folders": {"inbox": [], "outbox": [], "queued": [], "expired": []}, "generated_at": 1}))
            }
        },
        warn.as_ref(),
    )
    .await;
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(value["method"], "mailbox.list");
    assert_eq!(value["data"]["generatedAt"], 1);
    assert!(value.get("error").is_none());

    let (_, warn) = warnings();
    let frame = handle_mailbox_action(
        &json!("mailbox.detail"),
        Some(&json!({})),
        |_, _| async { Ok(json!({})) },
        warn.as_ref(),
    )
    .await;
    let value: Value = serde_json::from_str(&frame).unwrap();
    assert!(value["error"].as_str().unwrap().contains("message_id"));
}

#[tokio::test]
async fn mailbox_dispatch_parses_once_without_expect_for_every_method_shape() {
    let (_, warn) = warnings();
    for method in [
        json!("mailbox.unknown"),
        json!("MAILBOX.LIST"),
        json!("mailbox.list "),
        json!(42),
        Value::Null,
    ] {
        let frame =
            handle_mailbox_action(&method, None, |_, _| async { Ok(json!({})) }, warn.as_ref())
                .await;
        let value: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(
            value["error"], "Unsupported mailbox method",
            "method: {method}"
        );
    }

    for method in crate::mailbox_api::MAILBOX_RPC_METHODS {
        let (_, warn) = warnings();
        let name = method.to_owned();
        let frame = handle_mailbox_action(
            &json!(name),
            Some(&json!({ "message_id": "m1", "correlation_id": "c1" })),
            |_, _| async { Ok(json!({})) },
            warn.as_ref(),
        )
        .await;
        let value: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(value["method"], name);
        assert!(
            value.get("error").is_none(),
            "unexpected error for {name}: {value}"
        );
    }
}
