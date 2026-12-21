//! Tests for the detached-observer cap (#651, #741).

use super::{arm_detached_cap, DETACHED_CAP_CODE, DETACHED_TURN_CAP_MS};
use crate::session_turns::{SessionTurnRegistry, Subscription};
use crate::test_support::RecordingSink;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const KEY: &str = "/home/op/proj\0web";

fn running(key: &str) -> (Arc<SessionTurnRegistry>, Arc<RecordingSink>, Subscription) {
    let turns = Arc::new(SessionTurnRegistry::default());
    let captured = Arc::new(RecordingSink::new());
    turns.begin(key);
    let subscription = turns.subscribe(key, captured.clone());
    (turns, captured, subscription)
}

#[test]
fn constants_match_the_client_contract() {
    assert_eq!(DETACHED_CAP_CODE, "detached_turn_cap");
    assert_eq!(DETACHED_TURN_CAP_MS, 10 * 60_000);
}

#[tokio::test(start_paused = true)]
async fn settles_the_tapped_run_and_releases_the_ipc() {
    let (turns, captured, _subscription) = running(KEY);
    let released = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&released);
    let handle = arm_detached_cap(
        KEY.to_owned(),
        Arc::clone(&turns),
        move || flag.store(true, Ordering::SeqCst),
        "web".to_owned(),
        |_| {},
        5,
    );
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(10)).await;
    tokio::task::yield_now().await;

    let messages = captured.messages();
    assert_eq!(messages.len(), 1, "the sink heard exactly one terminal");
    let frame: Value = serde_json::from_str(&messages[0]).unwrap();
    assert_eq!(frame["type"], "stream");
    assert_eq!(frame["data"]["code"], DETACHED_CAP_CODE);
    assert!(
        released.load(Ordering::SeqCst),
        "the observer let the IPC go"
    );
    assert!(
        turns.is_active(KEY),
        "the cap does not pretend the run ended"
    );
    handle.stop();
}

#[tokio::test(start_paused = true)]
async fn another_session_hears_nothing_and_stop_cancels() {
    // One registry, two live sessions: the key is what separates them.
    let turns = Arc::new(SessionTurnRegistry::default());
    let mine = Arc::new(RecordingSink::new());
    let other = Arc::new(RecordingSink::new());
    turns.begin(KEY);
    turns.begin("home");
    let _mine = turns.subscribe(KEY, mine.clone());
    let _other = turns.subscribe("home", other.clone());
    arm_detached_cap(
        KEY.to_owned(),
        Arc::clone(&turns),
        || {},
        "web".to_owned(),
        |_| {},
        5,
    );
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(10)).await;
    tokio::task::yield_now().await;
    assert_eq!(mine.len(), 1);
    assert_eq!(other.len(), 0, "another session's tab is not settled");

    let (turns, captured, _subscription) = running(KEY);
    let handle = arm_detached_cap(
        KEY.to_owned(),
        turns,
        || {},
        "web".to_owned(),
        |_| {},
        60_000,
    );
    handle.stop();
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_millis(100)).await;
    tokio::task::yield_now().await;
    assert!(
        captured.messages().is_empty(),
        "no frame before the cap elapses"
    );
}
