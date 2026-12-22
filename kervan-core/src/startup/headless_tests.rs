//! Companion tests for `headless.rs`: the cron/wake failure-prefix contract.
use super::*;
use engine::query_engine::{EngineError, QueryResult};

fn engine_error(code: &str, message: &str) -> EngineError {
    EngineError {
        code: code.to_string(),
        message: message.to_string(),
        details: None,
    }
}

fn query_result(
    status: QueryStatus,
    text: Option<&str>,
    error: Option<EngineError>,
) -> QueryResult {
    QueryResult {
        status,
        error,
        text: text.map(str::to_string),
        stop_reason: None,
        total_cost_usd: 0.0,
        usage: EMPTY_USAGE,
        num_turns: 1,
        duration_ms: 0,
    }
}

fn chunk(content: &str) -> EngineEvent {
    EngineEvent::AssistantChunk {
        content: content.to_string(),
        tool_use_id: None,
    }
}

/// Drives the pure reducer/finalizer exactly as `build_headless_runner` does.
fn run_events(events: Vec<EngineEvent>) -> String {
    let mut output = HeadlessRunOutput::default();
    for event in events {
        if output.apply(event) {
            break;
        }
    }
    output.finish()
}

#[test]
fn prefixes_failure_when_error_follows_partial_assistant_chunk() {
    let result = run_events(vec![
        chunk("Checking PRs..."),
        EngineEvent::Error(engine_error("api_error", "rate limited")),
    ]);
    assert!(
        result.starts_with("(failed:"),
        "cron classifies failures by the (failed: prefix, got: {result}"
    );
    assert_eq!(result, "(failed: api_error: rate limited)\nChecking PRs...");
}

#[test]
fn prefixes_failure_when_terminal_result_error_follows_partial_assistant_chunk() {
    let result = run_events(vec![
        chunk("Checking PRs..."),
        EngineEvent::Result(query_result(
            QueryStatus::Error,
            None,
            Some(engine_error("fallback_exhausted", "all models failed")),
        )),
    ]);
    assert!(
        result.starts_with("(failed:"),
        "cron classifies failures by the (failed: prefix, got: {result}"
    );
    assert_eq!(
        result,
        "(failed: fallback_exhausted: all models failed)\nChecking PRs..."
    );
}

#[test]
fn prefixes_failure_when_error_status_has_no_structured_error_and_partial_text() {
    let result = run_events(vec![
        chunk("Checking PRs..."),
        EngineEvent::Result(query_result(QueryStatus::Error, None, None)),
    ]);
    assert!(
        result.starts_with("(failed:"),
        "cron classifies failures by the (failed: prefix, got: {result}"
    );
    assert_eq!(
        result,
        "(failed: query_error: engine reported failure)\nChecking PRs..."
    );
}

#[test]
fn returns_failure_marker_when_error_status_has_no_structured_error_and_no_text() {
    let result = run_events(vec![EngineEvent::Result(query_result(
        QueryStatus::Error,
        None,
        None,
    ))]);
    assert!(result.starts_with("(failed:"));
    assert_eq!(result, "(failed: query_error: engine reported failure)");
}

#[test]
fn keeps_partial_output_without_failure_prefix_when_no_error() {
    let result = run_events(vec![
        chunk("Checking PRs..."),
        EngineEvent::Result(query_result(QueryStatus::Complete, None, None)),
    ]);
    assert!(
        !result.starts_with("(failed:"),
        "clean run must not be marked failed"
    );
    assert_eq!(result, "Checking PRs...");
}

#[test]
fn returns_failure_marker_when_empty_stream_hits_error() {
    let result = run_events(vec![EngineEvent::Error(engine_error("tool_error", "boom"))]);
    assert!(result.starts_with("(failed:"));
    assert_eq!(result, "(failed: tool_error: boom)");
}

#[test]
fn returns_no_output_when_empty_stream_completes_cleanly() {
    let result = run_events(vec![EngineEvent::Result(query_result(
        QueryStatus::Complete,
        None,
        None,
    ))]);
    assert!(!result.starts_with("(failed:"));
    assert_eq!(result, "(no output)");
}

#[test]
fn uses_terminal_result_text_when_no_chunks_streamed() {
    let result = run_events(vec![EngineEvent::Result(query_result(
        QueryStatus::Complete,
        Some("final answer"),
        None,
    ))]);
    assert_eq!(result, "final answer");
}
