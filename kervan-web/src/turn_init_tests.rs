//! Tests for the turn half of the init handshake (#651, #741).

use super::{resolve_turn_init, TurnInitDeps};
use crate::session_turns::{SessionTurnRegistry, TurnOutcome};
use crate::test_support::RecordingSink;
use std::sync::{Arc, Mutex};

type WarnLog = (Arc<Mutex<Vec<String>>>, Arc<dyn Fn(&str) + Send + Sync>);

fn warnings() -> WarnLog {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    (
        lines,
        Arc::new(move |message: &str| {
            sink.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(message.to_owned());
        }),
    )
}

#[tokio::test(start_paused = true)]
async fn unseen_session_is_answered_by_the_daemon() {
    let (lines, warn) = warnings();
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::new(SessionTurnRegistry::default()),
        "home".to_owned(),
        Some(true),
        Arc::new(RecordingSink::new()),
        || true,
        || async { None },
        warn,
    ));
    let active = init.active;
    init.stop();
    assert_eq!(active, Some(true));
    assert_eq!(lines.lock().unwrap().len(), 1, "the orphan watch was armed");

    let (lines, warn) = warnings();
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::new(SessionTurnRegistry::default()),
        "home".to_owned(),
        Some(false),
        Arc::new(RecordingSink::new()),
        || true,
        || async { None },
        warn,
    ));
    let active = init.active;
    init.stop();
    assert_eq!(active, Some(false));
    assert!(lines.lock().unwrap().is_empty(), "nothing to watch");
}

#[tokio::test(start_paused = true)]
async fn unknown_to_both_is_unknown_and_a_drained_record_defers() {
    let (_, warn) = warnings();
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::new(SessionTurnRegistry::default()),
        "home".to_owned(),
        None,
        Arc::new(RecordingSink::new()),
        || true,
        || async { None },
        warn,
    ));
    let active = init.active;
    init.stop();
    assert_eq!(active, None, "omit the field, keep the client's guess");

    let turns = Arc::new(SessionTurnRegistry::default());
    turns.begin("home");
    turns.end("home");
    let (lines, warn) = warnings();
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::clone(&turns),
        "home".to_owned(),
        Some(true),
        Arc::new(RecordingSink::new()),
        || true,
        || async { None },
        warn,
    ));
    let active = init.active;
    init.stop();
    assert_eq!(active, Some(true));
    assert_eq!(lines.lock().unwrap().len(), 1, "the daemon answer is used");
}

#[tokio::test(start_paused = true)]
async fn a_run_this_process_started_taps_the_stream() {
    let turns = Arc::new(SessionTurnRegistry::default());
    turns.begin("home");
    let captured = Arc::new(RecordingSink::new());
    let (_, warn) = warnings();
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::clone(&turns),
        "home".to_owned(),
        Some(false),
        captured.clone(),
        || true,
        || async { None },
        warn,
    ));
    let active = init.active;
    assert_eq!(active, Some(true), "the record wins over the probe");
    turns.broadcast("home", "frame-1");
    assert_eq!(captured.messages(), vec!["frame-1".to_owned()]);
    init.stop();
    turns.broadcast("home", "frame-2");
    assert_eq!(
        captured.messages(),
        vec!["frame-1".to_owned()],
        "tap released"
    );
}

#[tokio::test(start_paused = true)]
async fn a_detached_outcome_rides_along_exactly_once() {
    let turns = Arc::new(SessionTurnRegistry::default());
    turns.begin("home");
    turns.record_terminal("home", TurnOutcome::Error, true);
    turns.end("home");
    let (_, warn) = warnings();
    let first = resolve_turn_init(TurnInitDeps::new(
        Arc::clone(&turns),
        "home".to_owned(),
        Some(false),
        Arc::new(RecordingSink::new()),
        || true,
        || async { None },
        warn,
    ));
    assert_eq!(first.active, Some(false));
    assert_eq!(first.outcome, Some(TurnOutcome::Error));
    first.stop();

    let (_, warn) = warnings();
    let second = resolve_turn_init(TurnInitDeps::new(
        turns,
        "home".to_owned(),
        None,
        Arc::new(RecordingSink::new()),
        || true,
        || async { None },
        warn,
    ));
    let outcome = second.outcome;
    second.stop();
    assert_eq!(outcome, None, "consumed by the first read");
}
