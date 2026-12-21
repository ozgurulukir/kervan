//! Tests for the orphan-turn watch (#741).

use super::{
    daemon_turn_state, is_busy_refusal, orphan_terminal, spawn_orphan_watch, watch_orphan_turn,
    WatchDeps, BUSY_SETTLE_MESSAGES, JSONRPC_SESSION_BUSY,
};
use crate::test_support::RecordingSink;
use serde_json::{json, Value};
use std::sync::Arc;

#[test]
fn daemon_state_passes_through_and_unknown_is_never_idle() {
    assert_eq!(
        daemon_turn_state(Some(&json!({"turn_busy": true, "session_id": "home"}))).busy,
        Some(true)
    );
    let parsed = daemon_turn_state(Some(&json!({"turn_busy": false, "session_id": "abc-web"})));
    assert_eq!(parsed.busy, Some(false));
    assert_eq!(parsed.session_id.as_deref(), Some("abc-web"));
    assert_eq!(daemon_turn_state(Some(&json!({}))).busy, None);
    assert_eq!(daemon_turn_state(None).busy, None);
    assert_eq!(daemon_turn_state(Some(&Value::Null)).session_id, None);
}

#[test]
fn busy_refusal_uses_the_code_with_a_prose_fallback() {
    assert!(is_busy_refusal(Some(JSONRPC_SESSION_BUSY), "boom"));
    assert!(!is_busy_refusal(Some(-32002), "boom"));
    assert!(is_busy_refusal(None, "Session Busy: another client"));
    assert!(!is_busy_refusal(None, "socket gone"));
}

#[test]
fn synthesized_terminal_matches_the_client_error_handler() {
    let frame: Value = serde_json::from_str(&orphan_terminal("boom", "x")).unwrap();
    assert_eq!(
        frame,
        json!({"type": "stream", "data": {"type": "error", "code": "x", "message": "boom"}})
    );
}

#[tokio::test(start_paused = true)]
async fn settles_once_the_daemon_reports_the_run_over() {
    let captured = Arc::new(RecordingSink::new());
    let mut poll_count = 0;
    let deps = WatchDeps::new(
        || {
            poll_count += 1;
            async move { Some(false) }
        },
        captured.clone(),
        || true,
    );
    watch_orphan_turn(deps).await;
    assert!(poll_count >= 1);
    let messages = captured.messages();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("orphan_turn_lost"));
    assert!(messages[0].contains("restarting"));
}

#[tokio::test(start_paused = true)]
async fn unknown_and_dead_tab_never_settle_the_tab() {
    let captured = Arc::new(RecordingSink::new());
    let deps = WatchDeps::new(|| async { None }, captured.clone(), || true);
    let handle = spawn_orphan_watch(deps);
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    handle.stop();
    assert!(captured.messages().is_empty());

    let captured = Arc::new(RecordingSink::new());
    let deps = WatchDeps::new(|| async { Some(false) }, captured.clone(), || false);
    watch_orphan_turn(deps).await;
    assert!(captured.messages().is_empty());
}

#[tokio::test(start_paused = true)]
async fn busy_case_uses_its_own_words_and_the_cap_fires() {
    let captured = Arc::new(RecordingSink::new());
    let mut deps = WatchDeps::new(|| async { Some(false) }, captured.clone(), || true);
    deps.messages = BUSY_SETTLE_MESSAGES;
    watch_orphan_turn(deps).await;
    let messages = captured.messages();
    assert!(messages[0].contains("turn_over"));
    assert!(messages[0].contains("blocking this session is over"));
    assert!(!messages[0].contains("restarting"));

    let captured = Arc::new(RecordingSink::new());
    let mut deps = WatchDeps::new(|| async { Some(true) }, captured.clone(), || true);
    deps.cap_ms = 5;
    watch_orphan_turn(deps).await;
    assert!(captured.messages()[0].contains("orphan_turn_cap"));
}
