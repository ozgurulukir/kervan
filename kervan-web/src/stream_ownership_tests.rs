//! Tests for the terminal-event response guard and pending-turn counter.

use super::{may_forward_terminal_event, PendingTurnTracker};
use serde_json::{json, Value};

#[test]
fn terminal_events_forward_while_a_turn_is_in_flight() {
    assert!(may_forward_terminal_event(
        &json!({"type": "result"}),
        Some(7),
        true
    ));
    assert!(may_forward_terminal_event(
        &json!({"type": "error"}),
        Some(7),
        true
    ));
}

#[test]
fn late_terminal_events_are_dropped_without_a_pending_turn() {
    assert!(!may_forward_terminal_event(
        &json!({"type": "result"}),
        Some(7),
        false
    ));
    assert!(!may_forward_terminal_event(
        &json!({"type": "error"}),
        Some(7),
        false
    ));
}

#[test]
fn non_terminal_events_pass_regardless_of_pending_state() {
    assert!(may_forward_terminal_event(
        &json!({"type": "assistant_chunk"}),
        Some(7),
        false
    ));
    assert!(may_forward_terminal_event(
        &json!({"type": "state_update"}),
        Some(7),
        false
    ));
}

#[test]
fn legacy_daemon_keeps_unconditional_forwarding() {
    assert!(may_forward_terminal_event(
        &json!({"type": "result"}),
        None,
        false
    ));
    assert!(may_forward_terminal_event(
        &json!({"type": "error"}),
        None,
        false
    ));
    assert!(may_forward_terminal_event(&Value::Null, Some(7), true));
}

#[test]
fn the_counter_outlives_a_rejected_second_action() {
    let turns = PendingTurnTracker::default();
    turns.begin(); // submit in flight
    turns.begin(); // compact arrives, daemon rejects it
    turns.end(); // compact settles
    assert!(turns.has_pending(), "the surviving run still streams");
    turns.end();
    assert!(!turns.has_pending());
}

#[test]
fn tracker_is_clonable_and_shares_one_count() {
    let turns = PendingTurnTracker::default();
    let other = turns.clone();
    other.begin();
    assert!(turns.has_pending());
    turns.end();
    assert!(!other.has_pending());
}
