//! Hermetic integration tests for the WebSocket protocol layer.
//!
//! They compose the public turn registry, init resolver, watch and refusal
//! helpers in-process — no daemon, no HTTP server, no real state root.

use kervan_web::orphan_turn::ORPHAN_SETTLE_MESSAGES;
use kervan_web::rejection_log::RejectionLog;
use kervan_web::session_turns::{SessionTurnRegistry, TurnOutcome};
use kervan_web::sink::MessageSink;
use kervan_web::turn_init::{resolve_turn_init, TurnInitDeps};
use kervan_web::ws_reject::{
    outside_roots_refusal, CLOSE_WORKSPACE_NOT_ALLOWED, WORKSPACE_OUTSIDE_ROOTS_REASON,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Collector(Arc<Mutex<Vec<String>>>);

impl Collector {
    fn frames(&self) -> Vec<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl MessageSink for Collector {
    fn send(&self, text: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(text.to_owned());
    }
}

fn warn() -> Arc<dyn Fn(&str) + Send + Sync> {
    Arc::new(|_| {})
}

#[tokio::test(start_paused = true)]
async fn multi_tab_turn_routes_streams_and_carries_the_detached_outcome() {
    let turns = Arc::new(SessionTurnRegistry::default());
    let first_tab = Collector::default();
    let reattached_tab = Collector::default();

    // Tab A dispatches the run and taps it.
    turns.begin("sess-web");
    let subscription = turns.subscribe("sess-web", Arc::new(first_tab.clone()));

    // Tab B (re)attaches while the run is live and gets its own tap.
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::clone(&turns),
        "sess-web".to_owned(),
        Some(false),
        Arc::new(reattached_tab.clone()),
        || true,
        || async { None },
        warn(),
    ));
    assert_eq!(init.active, Some(true), "the registry wins over the probe");

    turns.broadcast("sess-web", "frame-1");
    assert_eq!(first_tab.frames(), vec!["frame-1".to_owned()]);
    assert_eq!(reattached_tab.frames(), vec!["frame-1".to_owned()]);

    // The owning tab is gone; the detached observer records the terminal.
    turns.record_terminal("sess-web", TurnOutcome::Result, true);
    turns.end("sess-web");
    let view = turns.attach_view("sess-web");
    assert!(!view.active);
    assert_eq!(view.outcome, Some(TurnOutcome::Result));
    assert_eq!(turns.attach_view("sess-web").outcome, None, "consumed once");

    init.stop();
    drop(subscription);
    turns.broadcast("sess-web", "frame-2");
    assert_eq!(first_tab.frames().len(), 1, "both taps are released");
    assert_eq!(reattached_tab.frames().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn orphan_recovery_synthesizes_a_terminal_for_an_unknown_session() {
    // A restarted gateway has no record: the daemon's busy answer is the only
    // truth, and the watch must settle the tab when the lock frees.
    let turns = Arc::new(SessionTurnRegistry::default());
    let captured = Collector::default();
    let init = resolve_turn_init(TurnInitDeps::new(
        Arc::clone(&turns),
        "home".to_owned(),
        Some(true),
        Arc::new(captured.clone()),
        || true,
        || async { Some(false) },
        warn(),
    ));
    assert_eq!(init.active, Some(true));

    for _ in 0..5 {
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
        if !captured.frames().is_empty() {
            break;
        }
    }
    let frames = captured.frames();
    assert_eq!(frames.len(), 1, "exactly one synthesized terminal");
    let frame: Value = serde_json::from_str(&frames[0]).unwrap();
    assert_eq!(frame["type"], "stream");
    assert_eq!(frame["data"]["code"], ORPHAN_SETTLE_MESSAGES.lost_code);
    init.stop();
}

#[test]
fn close_code_contract_matches_the_browser_classifier() {
    // Browser classifier since the #1239 cutover: `ui/src/transport/closeCodes.ts`.
    let source = include_str!("../../ui/src/transport/closeCodes.ts");
    let log = RejectionLog::with_clock(Arc::new(|_| {}), Arc::new(|| 0), 60_000, 64);
    let (frame, close) = outside_roots_refusal(&log, "/work", &[PathBuf::from("/srv")]);
    assert_eq!(close.code, CLOSE_WORKSPACE_NOT_ALLOWED);
    assert!(source.contains(&format!("= {};", close.code)));
    assert!(source.contains(close.reason.as_str()));
    assert_eq!(close.reason, WORKSPACE_OUTSIDE_ROOTS_REASON);
    assert!(frame.contains("allowed roots"));
    assert!(!frame.contains("/work"), "client paths are never echoed");
}
