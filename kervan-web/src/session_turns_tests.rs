//! Tests for the per-session turn registry (#651, #741).

use super::{terminal_stream_type, SessionTurnRegistry, TurnOutcome};
use crate::test_support::RecordingSink;
use std::sync::Arc;

fn sink() -> Arc<RecordingSink> {
    Arc::new(RecordingSink::new())
}

#[test]
fn terminal_stream_type_recognizes_exactly_two_events() {
    assert_eq!(
        terminal_stream_type(Some("result")),
        Some(TurnOutcome::Result)
    );
    assert_eq!(
        terminal_stream_type(Some("error")),
        Some(TurnOutcome::Error)
    );
    assert_eq!(terminal_stream_type(Some("assistant_chunk")), None);
    assert_eq!(terminal_stream_type(None), None);
}

#[test]
fn reads_never_invent_a_record_and_drained_turns_are_inactive() {
    let turns = SessionTurnRegistry::default();
    assert!(!turns.attach_view("home").active);
    assert!(!turns.is_active("home"));
    turns.end("home"); // stray end is a no-op
    turns.begin("home");
    assert!(turns.is_active("home"));
    turns.end("home");
    assert!(!turns.is_active("home"));
    assert!(!turns.attach_view("home").active);
}

#[test]
fn a_live_turn_taps_only_its_own_session_and_unsubscribes() {
    let turns = SessionTurnRegistry::default();
    turns.begin("home");
    assert!(turns.attach_view("home").active);
    let captured = sink();
    let subscription = turns.subscribe("home", captured.clone());
    turns.broadcast("home", "one");
    turns.broadcast("web", "other");
    assert_eq!(captured.messages(), vec!["one".to_owned()]);
    drop(subscription);
    turns.broadcast("home", "two");
    assert_eq!(captured.messages(), vec!["one".to_owned()]);
}

#[test]
fn detached_outcome_rides_to_exactly_one_attach() {
    let turns = SessionTurnRegistry::default();
    turns.begin("web");
    turns.record_terminal("web", TurnOutcome::Error, true);
    turns.end("web");
    let view = turns.attach_view("web");
    assert_eq!(view.outcome, Some(TurnOutcome::Error));
    assert!(!view.active);
    assert_eq!(turns.attach_view("web").outcome, None);
}

#[test]
fn attached_terminal_carries_no_outcome_and_new_run_supersedes_it() {
    let turns = SessionTurnRegistry::default();
    turns.begin("home");
    turns.record_terminal("home", TurnOutcome::Result, false);
    turns.end("home");
    assert_eq!(turns.attach_view("home").outcome, None);
    turns.begin("home");
    turns.record_terminal("home", TurnOutcome::Result, true);
    turns.end("home");
    turns.begin("home"); // a new run clears the stale outcome
    assert_eq!(turns.attach_view("home").outcome, None);
}

#[test]
fn nested_dispatches_outlive_a_rejected_second_action() {
    let turns = SessionTurnRegistry::default();
    turns.begin("home"); // submit
    turns.begin("home"); // compact, rejected as busy
    turns.end("home"); // compact settles
    assert!(turns.attach_view("home").active, "submit still streaming");
    turns.end("home");
    assert!(!turns.attach_view("home").active);
}

#[test]
fn taps_are_released_when_the_dispatch_set_drains() {
    let turns = SessionTurnRegistry::default();
    turns.begin("home");
    let captured = sink();
    let _subscription = turns.subscribe("home", captured.clone());
    turns.end("home");
    turns.begin("home"); // a later run must not leak into the old tap
    turns.broadcast("home", "later");
    turns.end("home");
    assert!(captured.messages().is_empty());
}

#[test]
fn a_key_mismatch_reaches_no_sink() {
    // Detached caps broadcast under the key the run BEGAN with; a bare session
    // id reaches nobody (#741 review).
    let turns = SessionTurnRegistry::default();
    let captured = sink();
    let _subscription = turns.subscribe("/tmp/proj\0web", captured.clone());
    turns.begin("/tmp/proj\0web");
    turns.broadcast("web", "cap");
    assert!(captured.messages().is_empty());
    turns.broadcast("/tmp/proj\0web", "cap");
    assert_eq!(captured.messages(), vec!["cap".to_owned()]);
}
