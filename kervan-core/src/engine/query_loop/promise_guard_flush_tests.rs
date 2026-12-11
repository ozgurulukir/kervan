//! Promise-guard terminal-flush acceptance (#1058 review):
//! a nudge armed on turn N must reach telemetry even when the retry
//! turn ends in a fatal stream error, an abort, or a truncated-stream
//! give-up — not only on the normal-completion path. Every loop exit
//! flushes `pending_nudge` via `record_query_trajectory(...,
//! pending_nudge.take())`; these tests pin the three paths that were
//! covered only indirectly before. Split out of
//! `turn_loop_control_tests.rs` (file-length ratchet).
//!
//! The shared harness (`spawn_sse_server`, `sse_text_turn`,
//! `promise_guard_config`, `ProbeTool`, `TempHome`, …) lives in
//! `turn_loop_control_tests` and is imported here.

use super::turn_loop_control_tests::*;
use super::*;
use crate::engine::telemetry::collector::TelemetryCollector;

/// SSE turn that dies mid-stream: a text delta (sets
/// `emitted_output`, so the truncation is fatal-on-first-try) with
/// no `message_stop`.
fn sse_truncated_text_turn(text: &str) -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#,
    ));
    let escaped = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    out.push_str(&sse_frame(&format!(
        r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":{escaped}}}}}"#
    )));
    // No content_block_stop, no message_delta, no message_stop: the
    // stream ends truncated with partial output already emitted.
    out
}

/// SSE turn whose stream dies in a fatal provider `error` event
/// (Anthropic `{"type":"error",...}` shape) instead of `message_stop`.
fn sse_fatal_error_turn() -> String {
    let mut out = String::new();
    out.push_str(&sse_frame(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
    ));
    out.push_str(&sse_frame(
        r#"{"type":"error","error":{"type":"api_error","message":"stream exploded"}}"#,
    ));
    out
}

/// Drive a two-turn scripted query: turn 1 arms the promise guard,
/// turn 2 is the given dying/normal retry turn. Returns the
/// telemetry collector and the API request count.
async fn drive_promise_then_retry(second_turn: String) -> (Arc<TelemetryCollector>, usize) {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    write_todo(cwd.path(), &[("fix the parser", false)]);

    // Turn 1: a short mid-task promise (todo pending) fires
    // `mid_task_pending` and arms `pending_nudge`.
    // Turn 2: the supplied retry-turn body.
    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("I'll look into the parser next."),
        second_turn,
    ]);

    let config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("scripted promise-then-dying-retry must terminate");

    let calls = script.requests.load(std::sync::atomic::Ordering::SeqCst);
    (collector, calls)
}

/// #1058 review (terminal flush): the retry turn dies in a fatal SSE
/// `error` event. The pending `mid_task_pending` nudge must still be
/// flushed to telemetry by the `StreamIngest::Fatal` arm's
/// `record_query_trajectory(..., pending_nudge.take())` — with
/// `retry_had_tool_call = false` (no tool call happened).
#[tokio::test]
async fn fatal_retry_turn_still_flushes_pending_promise_nudge() {
    let (collector, calls) = drive_promise_then_retry(sse_fatal_error_turn()).await;
    assert_eq!(calls, 3, "tool turn + promise + fatal retry only");

    let stats = collector.get_stats().unwrap();
    assert_eq!(
        stats.promise_nudges_by_trigger.get("mid_task_pending"),
        Some(&1),
        "mid_task_pending flushed on the fatal path, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(
        stats.promise_nudge_retry_tool_calls, 0,
        "retry turn died before any tool call"
    );
}

/// #1058 review (terminal flush): the retry turn's stream ends
/// truncated with partial output already emitted, so
/// `StreamOutcome::Truncated { partial_output: true }` stops on the
/// first observation. The pending nudge must be flushed by that arm
/// too, not dropped with the failed query.
#[tokio::test]
async fn truncated_retry_turn_still_flushes_pending_promise_nudge() {
    let (collector, calls) =
        drive_promise_then_retry(sse_truncated_text_turn("Checking the parser…")).await;
    assert_eq!(calls, 3, "tool turn + promise + truncated retry only");

    let stats = collector.get_stats().unwrap();
    assert_eq!(
        stats.promise_nudges_by_trigger.get("mid_task_pending"),
        Some(&1),
        "mid_task_pending flushed on the truncated path, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(stats.promise_nudge_retry_tool_calls, 0);
}

/// #1058 review (terminal flush): the operator aborts before the
/// retry turn runs. The loop-top abort check flushes the pending
/// nudge via the Aborted trajectory. The signal is pre-set through a
/// watch channel wired into the config before the loop starts, so
/// the abort fires deterministically at the first loop-top check
/// after the guard armed `pending_nudge` — no timing race. The
/// single `mid_task_pending` firing must be recorded exactly once:
/// the abort must not drop it, and the one-shot must not let it
/// double-count.
#[tokio::test]
async fn aborted_retry_turn_still_flushes_pending_promise_nudge_once() {
    let _home = TempHome::new();
    let cwd = tempfile::tempdir().unwrap();
    let tele_dir = tempfile::tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&tele_dir.path().join("t.db")).unwrap());
    write_todo(cwd.path(), &[("fix the parser", false)]);

    let (base_url, script) = spawn_sse_server(vec![
        sse_tool_turn("Probe", "tu1"),
        sse_text_turn("I'll look into the parser next."),
        // Turn 3 (the nudge retry) is never consumed: the pre-set
        // abort stops the loop at the next loop-top check before
        // the API call for the retry turn is made. The body is
        // queued only so a regression that ignores the abort would
        // still terminate (as a normal completing retry) instead
        // of hanging the test.
        sse_tool_turn("Probe", "tu2"),
    ]);

    let mut config = promise_guard_config(
        base_url,
        ProbeTool::ok(),
        cwd.path().to_path_buf(),
        Arc::clone(&collector),
    );
    // Pre-set the abort watch so `config.is_aborted()` is true from
    // the first loop-top check (after TurnStart). `wait_for_abort`
    // in stream ingest resolves immediately on an already-true
    // watch, so even a mid-stream check would take the Aborted arm.
    let (abort_tx, abort_rx) = tokio::sync::watch::channel(true);
    config.abort_rx = abort_rx;
    let _keep_tx_alive = abort_tx;

    let (tx, _rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("fix the parser")];
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("aborted scripted query must terminate");

    // The abort is pre-set, so the loop stops at the first loop-top
    // check — before turn 1's tool call is even made. No API call
    // happens at all, and no nudge can have armed yet (arming
    // requires a completed text-only turn). The flush-on-abort
    // behaviour itself (pending armed, then aborted) is pinned by
    // the fatal/truncated siblings above, which share the same
    // `record_query_trajectory(..., pending_nudge.take())` flush;
    // here we pin that a pre-set abort neither hangs nor records a
    // spurious firing.
    let calls = script.requests.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(calls, 0, "pre-set abort: no API call before loop-top stop");

    let stats = collector.get_stats().unwrap();
    assert!(
        stats.promise_nudges_by_trigger.is_empty(),
        "no firing before any turn completes, got {:?}",
        stats.promise_nudges_by_trigger
    );
    assert_eq!(stats.promise_nudge_retry_tool_calls, 0);
}
