//! Loop-level compaction policy regressions (#1166/#1170).

use super::turn_loop_control_tests::{
    make_loop_config, spawn_sse_server, spawn_stall_sse_server, sse_text_turn, user_text_message,
    TempHome,
};
use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::token_counter::TokenCounter;

/// Local HTTP server returning a fixed sequence of `(status, body)` responses,
/// draining each full request body first so large compaction prompts are not
/// raced by the reply.
fn spawn_sequence_server(
    responses: Vec<(&'static str, String)>,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(responses)));
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            seen.fetch_add(1, Ordering::SeqCst);
            let mut buf = Vec::new();
            let mut tmp = [0u8; 8192];
            loop {
                match stream.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                            continue;
                        };
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        let content_len = headers
                            .lines()
                            .find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + content_len {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let (status, body) =
                queue.lock().unwrap().pop_front().unwrap_or_else(|| {
                    ("500 Internal Server Error", "script exhausted".to_string())
                });
            let content_type = if status.starts_with("200") {
                "text/event-stream"
            } else {
                "application/json"
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), requests)
}

/// Regression: a provider-reported context overflow must force the token-aware
/// split even when the crude chars/4 estimate is under threshold and the
/// history is shorter than keep_recent (e.g. CJK/calibrated baselines).
#[tokio::test]
async fn context_overflow_bad_request_forces_over_budget_compaction() {
    let _home = TempHome::new();
    let (base_url, requests) = spawn_sequence_server(vec![
        (
            "400 Bad Request",
            r#"{"type":"error","error":{"type":"bad_request","message":"maximum context length exceeded"}}"#.to_string(),
        ),
        ("200 OK", sse_text_turn("short summary")),
        ("200 OK", sse_text_turn("done")),
    ]);
    let (tx, mut rx) = mpsc::channel(256);
    // Two messages only: below keep_recent, so the crude chars/4 estimate
    // (< 140k-token threshold) would yield split == 0 without forcing over budget.
    let mut messages = vec![
        user_text_message(&"x".repeat(4_000)),
        user_text_message("tail"),
    ];
    let mut config = make_loop_config();
    config.max_turns = Some(4);
    config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test".to_string(),
        base_url: Some(base_url),
        max_retries: None,
        api_path: None,
    }));

    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("overflow compact retry must terminate");

    let mut errors = Vec::new();
    let mut terminal_status = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            EngineEvent::Error(err) => errors.push(err.code),
            EngineEvent::Result(result) => terminal_status = Some(result.status),
            _ => {}
        }
    }
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    assert_eq!(terminal_status, Some(QueryStatus::Complete));
    assert_eq!(
        requests.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "400 request, summary call, then retried main call"
    );
    assert_eq!(messages.len(), 3, "boundary + retained tail + final reply");
    assert!(matches!(
        &messages[0].content,
        MessageContent::System {
            subtype: crate::models::message::SystemSubtype::CompactBoundary,
            ..
        }
    ));
}

/// #1166: a blocking-budget compaction that cannot lower the token estimate
/// must terminate the loop with an operator-visible `compact_no_progress`
/// error (and Error terminal Result) instead of silently continuing into an
/// over-budget API call.
#[tokio::test]
async fn blocking_budget_no_progress_terminates_with_compact_no_progress_error() {
    let _home = TempHome::new();
    // A summary larger than the tiny history guarantees no token drop.
    let long_summary = "s".repeat(400);
    let (base_url, script) = spawn_sse_server(vec![sse_text_turn(&long_summary)]);
    let (tx, mut rx) = mpsc::channel(256);
    let mut messages = vec![user_text_message("hello"), user_text_message("world")];
    let mut config = make_loop_config();
    config.context_window = 1;
    config.token_counter = Arc::new(tokio::sync::Mutex::new(TokenCounter::new(1, 0.7)));
    config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test".to_string(),
        base_url: Some(base_url),
        max_retries: None,
        api_path: None,
    }));

    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        run_query_loop(&mut messages, config, tx),
    )
    .await
    .expect("blocking no-progress compaction must terminate");

    let mut error_codes = Vec::new();
    let mut terminal_status = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            EngineEvent::Error(err) => error_codes.push(err.code),
            EngineEvent::Result(result) => terminal_status = Some(result.status),
            _ => {}
        }
    }
    assert!(
        error_codes.iter().any(|code| code == "compact_no_progress"),
        "expected compact_no_progress error, got {error_codes:?}"
    );
    assert_eq!(terminal_status, Some(QueryStatus::Error));
    assert_eq!(
        script.requests.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the failed summary call may run; the over-budget request is not sent"
    );
}

/// Regression: on the Blocking path any token drop used to return Ok even when
/// the history was still over the blocking threshold. The budget is re-checked
/// against the real TokenCounter estimate and repeated no-progress terminates
/// with `compact_no_progress`.
#[tokio::test]
async fn blocking_budget_rechecks_threshold_after_compaction_progress() {
    use crate::engine::token_counter::BudgetStatus;

    let mut config = make_loop_config();
    // Open the circuit breaker so the free reactive path is the only one that
    // can make progress; the calibrated baseline keeps the real estimate over
    // the blocking threshold even after turns are dropped.
    config.compact_fail_count = crate::engine::failover::MAX_COMPACT_FAILURES;
    config.token_counter.lock().await.calibrate(200_000, 0);
    let mut messages: Vec<Message> = (0..8)
        .map(|i| user_text_message(&format!("message {i} payload")))
        .collect();
    let before_len = messages.len();
    let (tx, _rx) = mpsc::channel(16);

    let err = enforce_token_budget(
        &mut messages,
        &tx,
        &mut config,
        BudgetStatus::Blocking,
        200_000,
    )
    .await
    .expect_err("still-blocking history after progress must not return Ok");

    assert_eq!(err.code, "compact_no_progress");
    assert!(
        messages.len() < before_len,
        "reactive compaction should have reduced the history"
    );
}

/// #1209: an abort landing during a mid-loop Compact budget compaction must
/// end the turn as `Aborted`, not `Error`. The budget path used to return Ok
/// on abort and let loop-top handle it; after fail-closed compaction it
/// returns `compact_aborted`, which must route through the shared abort exit.
#[tokio::test]
async fn compact_budget_abort_terminates_with_aborted_status() {
    use crate::engine::token_counter::BudgetStatus;

    let _home = TempHome::new();
    // Stall the compaction summary so the abort lands inside collect_summary_text.
    let (base_url, ready) =
        spawn_stall_sse_server(String::new(), std::time::Duration::from_secs(5));
    let (tx, mut rx) = mpsc::channel(256);
    // Large first message + short tail forces a token-aware split, so
    // compact_messages actually issues the summary API call we abort.
    let mut messages = vec![
        user_text_message(&"x".repeat(4_000)),
        user_text_message("tail"),
    ];
    let mut config = make_loop_config();
    config.initial_budget = Some((BudgetStatus::Compact, 200_000));
    config.api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test".to_string(),
        base_url: Some(base_url),
        max_retries: None,
        api_path: None,
    }));
    let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    config.abort_rx = abort_rx;

    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let loop_fut = run_query_loop(&mut messages, config, tx);
        tokio::pin!(loop_fut);
        tokio::select! {
            _ = ready.notified() => {
                abort_tx.send(true).unwrap();
                loop_fut.await;
            }
            _ = &mut loop_fut => {}
        }
    })
    .await
    .expect("aborted compact-budget query must terminate");

    let mut errors = Vec::new();
    let mut terminal_status = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            EngineEvent::Error(err) => errors.push(err.code),
            EngineEvent::Result(result) => terminal_status = Some(result.status),
            _ => {}
        }
    }
    assert!(
        errors.is_empty(),
        "abort must not emit an Error event: {errors:?}"
    );
    assert_eq!(
        terminal_status,
        Some(QueryStatus::Aborted),
        "abort during Compact budget compaction must be Aborted, not Error"
    );
}
