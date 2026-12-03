//! Hermetic coverage for the two independent stall axes (#850) and tool naming (#844).

use super::*;
use serde_json::json;
use std::time::Duration;

fn tool_use(secret: &str) -> EngineEvent {
    EngineEvent::ToolUse {
        tool_name: "Bash".to_string(),
        input: json!({ "command": secret }),
        tool_use_id: "call-1".to_string(),
    }
}

fn tool_result() -> EngineEvent {
    EngineEvent::ToolResult {
        tool_use_id: "call-1".to_string(),
        output: json!({ "output": "sk-result-secret" }),
        is_error: false,
    }
}

#[test]
fn threshold_normalizes_zero_and_clamps_bounds() {
    assert_eq!(
        normalize_stall_threshold(0),
        DEFAULT_TURN_STALL_THRESHOLD_SECS
    );
    assert_eq!(normalize_stall_threshold(1), MIN_TURN_STALL_THRESHOLD_SECS);
    assert_eq!(
        normalize_stall_threshold(1_000_000),
        MAX_TURN_STALL_THRESHOLD_SECS
    );
    assert_eq!(normalize_stall_threshold(45), 45);
}

#[test]
fn stall_episode_warns_once_then_clears_on_resumed_stream() {
    let mut tracker = TurnProgressTracker::default();
    let t0 = Instant::now();
    let w0 = Utc::now();
    tracker.begin_turn(t0, w0);

    let (v0, newly0) = tracker.evaluate(true, t0 + Duration::from_secs(10), 30);
    assert!(!v0.turn_stalled);
    assert!(newly0.is_none());

    // Crosses threshold -> stalled + single newly_stalled trigger.
    let (v1, newly1) = tracker.evaluate(true, t0 + Duration::from_secs(31), 30);
    assert!(v1.turn_stalled);
    assert_eq!(newly1, Some(31));

    // Second check during same episode stays stalled without re-warning.
    let (v2, newly2) = tracker.evaluate(true, t0 + Duration::from_secs(45), 30);
    assert!(v2.turn_stalled);
    assert!(newly2.is_none());

    // Stream resumes with a chunk -> clears stall and preserves monotonicity.
    let chunk = EngineEvent::AssistantChunk {
        content: "hello".into(),
        tool_use_id: None,
    };
    tracker.observe_event(&chunk, t0 + Duration::from_secs(50), w0);
    let (v3, newly3) = tracker.evaluate(true, t0 + Duration::from_secs(52), 30);
    assert!(!v3.turn_stalled);
    assert!(newly3.is_none());
    assert!(v3.last_progress_at >= v1.last_progress_at);

    // Stalling again opens a second distinct episode.
    let (v4, newly4) = tracker.evaluate(true, t0 + Duration::from_secs(85), 30);
    assert!(v4.turn_stalled);
    assert_eq!(newly4, Some(35));
}

#[test]
fn long_tool_call_suppresses_stall_but_reports_overdue() {
    let mut tracker = TurnProgressTracker::default();
    let t0 = Instant::now();
    tracker.begin_turn(t0, Utc::now());
    tracker.observe_event(
        &tool_use("sk-argument-secret"),
        t0 + Duration::from_secs(1),
        Utc::now(),
    );

    // 2x the 300s silence threshold, no events — but a tool is in flight.
    let view = tracker.peek(true, t0 + Duration::from_secs(601), 300);
    assert!(!view.turn_stalled);
    assert_eq!(view.current_tool.as_deref(), Some("Bash"));
    assert_eq!(view.current_tool_elapsed_ms, Some(600_000));
    assert!(view.tool_overdue);

    // No stall incident may fire while the tool is running.
    let (_, newly_stalled) = tracker.evaluate(true, t0 + Duration::from_secs(602), 300);
    assert!(newly_stalled.is_none());

    // Tool returns; silence now counts against the model axis only.
    tracker.observe_event(&tool_result(), t0 + Duration::from_secs(603), Utc::now());
    let after = tracker.peek(true, t0 + Duration::from_secs(904), 300);
    assert!(after.turn_stalled);
    assert!(!after.tool_overdue);
    assert_eq!(after.current_tool, None);
    assert_eq!(after.current_tool_elapsed_ms, None);

    // Timers are monotonic: a later sample cannot un-stall without a new event.
    let later = tracker.peek(true, t0 + Duration::from_secs(1000), 300);
    assert!(later.turn_stalled);
}

#[test]
fn tool_arguments_and_output_never_enter_the_view() {
    let mut tracker = TurnProgressTracker::default();
    let t0 = Instant::now();
    tracker.begin_turn(t0, Utc::now());
    tracker.observe_event(&tool_use("sk-argument-secret"), t0, Utc::now());
    let view = tracker.peek(true, t0 + Duration::from_secs(2), 300);
    let rendered = format!("{view:?}");
    assert!(!rendered.contains("sk-argument-secret"));
    assert!(!rendered.contains("command"));

    tracker.observe_event(&tool_result(), t0 + Duration::from_secs(3), Utc::now());
    let after = tracker.peek(true, t0 + Duration::from_secs(4), 300);
    assert!(!format!("{after:?}").contains("sk-result-secret"));

    tracker.end_turn();
    let ended = tracker.peek(false, t0 + Duration::from_secs(5), 300);
    assert!(ended.current_tool.is_none());
    assert!(ended.current_tool_elapsed_ms.is_none());
    assert!(!ended.tool_overdue);
}
