//! Tests for the outbound transport guards.

use super::{
    BackpressureGuard, Heartbeat, SweepAction, CLOSE_BACKPRESSURE, HEARTBEAT_INTERVAL_MS,
    MAX_BUFFERED_BYTES, MISSES_BEFORE_TERMINATE,
};

#[test]
fn constants_match_rfc_and_the_node_gateway() {
    assert_eq!(MAX_BUFFERED_BYTES, 8 * 1024 * 1024);
    assert_eq!(HEARTBEAT_INTERVAL_MS, 30_000);
    assert_eq!(MISSES_BEFORE_TERMINATE, 2);
    assert_eq!(CLOSE_BACKPRESSURE, 1013);
}

#[test]
fn backpressure_refuses_past_the_ceiling_and_warns_once() {
    let guard = BackpressureGuard::default();
    assert!(guard.admit(MAX_BUFFERED_BYTES));
    assert!(!guard.admit(MAX_BUFFERED_BYTES + 1));

    let warnings = std::cell::RefCell::new(Vec::new());
    guard.warn_once("stream", MAX_BUFFERED_BYTES + 1, &|line| {
        warnings.borrow_mut().push(line.to_owned())
    });
    guard.warn_once("stream", MAX_BUFFERED_BYTES + 1, &|line| {
        warnings.borrow_mut().push(line.to_owned())
    });
    let lines = warnings.borrow();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("backpressure"));
    assert!(lines[0].contains("1013"));
    assert!(lines[0].contains("stream"));
}

#[test]
fn the_ceiling_is_configurable_per_socket() {
    let guard = BackpressureGuard::new(5);
    assert!(guard.admit(5));
    assert!(!guard.admit(10));
}

#[test]
fn heartbeat_terminates_after_two_missed_pongs_but_a_pong_resets() {
    let live = Heartbeat::default();
    let dead = Heartbeat::default();

    assert_eq!(live.sweep(), SweepAction::Ping);
    assert_eq!(dead.sweep(), SweepAction::Ping);
    live.on_pong();
    assert_eq!(dead.sweep(), SweepAction::Ping); // one miss is still grace
    assert_eq!(dead.sweep(), SweepAction::Terminate);
    assert_eq!(dead.sweep(), SweepAction::Ping); // reset after termination
    assert_eq!(live.sweep(), SweepAction::Ping); // answered socket never dies
}
