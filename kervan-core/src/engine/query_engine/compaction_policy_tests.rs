//! Compaction-policy regressions exercised through `QueryEngine`:
//! pre-query compact split safety, TailTrim alignment, zero-savings failure
//! semantics, and token-aware compaction of few giant messages.

use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::compact::pre_query::CompactPlan;
use crate::models::message::{ApiAssistantMessage, ApiUserMessage, SystemSubtype};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn sse_frame(payload: &str) -> String {
    format!("data: {payload}\n\n")
}

fn sse_text_turn(text: &str) -> String {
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
    out.push_str(&sse_frame(r#"{"type":"content_block_stop","index":0}"#));
    out.push_str(&sse_frame(
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":5}}"#,
    ));
    out.push_str(&sse_frame(r#"{"type":"message_stop"}"#));
    out
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Scripted Anthropic SSE server that drains each request body before
/// replying, so large compaction prompts never race a connection reset.
fn spawn_scripted_sse_server(bodies: Vec<String>) -> (String, Arc<AtomicUsize>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    let queue = Arc::new(Mutex::new(VecDeque::from(bodies)));
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let worker = Arc::clone(&queue);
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
                        let Some(pos) = find_header_end(&buf) else {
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
            let body = worker
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| sse_text_turn("script exhausted"));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), requests)
}

fn user_text(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn assistant_tool_use(id: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: "Bash".to_string(),
                    input: json!({}),
                }],
                stop_reason: Some("tool_use".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn assistant_text(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                stop_reason: Some("end_turn".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn tool_result(tool_use_id: &str, content: Value) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::Array(vec![json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": content,
                })]),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn system_note(content: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::System {
            subtype: SystemSubtype::CompactBoundary,
            content: content.to_string(),
        },
    }
}

fn engine_with(base_url: Option<String>, cwd: PathBuf, messages: Vec<Message>) -> QueryEngine {
    let config = QueryEngineConfig {
        cwd,
        tool_registry: None,
        tools: vec![],
        excluded_tools: vec![],
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url,
            max_retries: None,
            api_path: None,
        })),
        model: "test-model".to_string(),
        thinking_config: ThinkingConfig::Disabled,
        max_turns: None,
        max_budget_usd: None,
        custom_system_prompt: None,
        append_system_prompt: None,
        session_id: None,
        fallback_models: vec![],
        max_retries_per_model: 1,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        max_tokens: 16_384,
        max_tokens_budget: None,
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: None,
        services: EngineServices {
            project_instructions_loader: Some(Arc::new(|_| None)),
            ..EngineServices::default()
        },
        micro_compact: MicroCompactConfig::default(),
        api_timeout_secs: 300,
    };
    let mut engine = QueryEngine::new(config);
    engine.set_messages(messages);
    engine
}

fn retained_mentions_tool_id(messages: &[Message], id: &str) -> bool {
    messages.iter().skip(1).any(|msg| match &msg.content {
        MessageContent::Assistant { message, .. } => message.content.iter().any(
            |block| matches!(block, ContentBlock::ToolUse { id: tool_id, .. } if tool_id == id),
        ),
        MessageContent::User { message, .. } => matches!(&message.content, Value::Array(blocks)
        if blocks.iter().any(|block| {
            block.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                && block.get("tool_use_id").and_then(|v| v.as_str()) == Some(id)
        })),
        _ => false,
    })
}

/// Regression #1170(a): pre-query compact with an intervening System message
/// between the Assistant `ToolUse` and its User `tool_result` must not orphan
/// the tool_result (#750 shape).
#[tokio::test]
async fn pre_query_compact_keeps_intervening_system_tool_pair_together() {
    let (base_url, _requests) = spawn_scripted_sse_server(vec![sse_text_turn("summary")]);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut messages = vec![
        user_text("start"),
        user_text("context"),
        assistant_tool_use("tool-1"),
        system_note("intervening system note"),
        tool_result("tool-1", json!("ok")),
    ];
    for i in 0..8 {
        messages.push(user_text(&format!("filler {i}")));
    }
    // len = 13, raw split = 3 lands on the System note after the tool_use.
    assert_eq!(messages.len(), 13);
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);

    let changed = engine
        .execute_pre_query_compact(CompactPlan::Compact, 0)
        .await;
    assert!(changed, "pre-query compact should reduce history");
    let out = engine.get_messages();
    assert_eq!(out.len(), 9, "boundary + 8 retained fillers");
    assert!(
        !retained_mentions_tool_id(out, "tool-1"),
        "tool_use/tool_result pair must be summarized together"
    );
}

/// Regression #1170(b): TailTrim must align its cut so the retained window
/// never starts with an orphan tool_result.
#[tokio::test]
async fn tail_trim_retained_window_never_starts_with_orphan_tool_result() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut messages = Vec::new();
    for i in 0..3 {
        messages.push(user_text(&format!("early {i}")));
    }
    messages.push(assistant_tool_use("tool-t"));
    messages.push(system_note("intervening system note"));
    messages.push(tool_result("tool-t", json!("ok")));
    for i in 0..99 {
        messages.push(user_text(&format!("tail {i} payload")));
    }
    assert_eq!(messages.len(), 105);
    let mut engine = engine_with(None, dir.path().to_path_buf(), messages);

    let changed = engine
        .execute_pre_query_compact(CompactPlan::TailTrim, 0)
        .await;
    assert!(changed);
    let out = engine.get_messages();
    assert_eq!(out.len(), 99);
    assert!(
        !retained_mentions_tool_id(out, "tool-t"),
        "retained window must not hold a dangling tool_result"
    );
}

/// Regression #1170(c) / #1166: a zero-token-savings compact returns
/// `compact_no_progress`, leaves history untouched, and does not reset the
/// circuit breaker failure counter.
#[tokio::test]
async fn zero_token_savings_compact_does_not_reset_fail_count() {
    let long_summary = "a".repeat(5_000);
    let (base_url, requests) = spawn_scripted_sse_server(vec![sse_text_turn(&long_summary)]);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut messages = vec![user_text("x")];
    for _ in 0..10 {
        messages.push(user_text("y"));
    }
    let uuids_before: Vec<String> = messages.iter().map(|m| m.uuid.clone()).collect();
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);
    engine.compact_fail_count = 2;

    let changed = engine
        .execute_pre_query_compact(CompactPlan::Compact, 0)
        .await;
    assert!(!changed);
    assert_eq!(
        engine.compact_fail_count, 3,
        "zero-token-savings compact must count as failure, not reset the breaker"
    );
    assert_eq!(
        engine
            .get_messages()
            .iter()
            .map(|m| m.uuid.clone())
            .collect::<Vec<_>>(),
        uuids_before,
        "failed compact must leave history untouched"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

/// Regression #1166: few messages but >500k estimated tokens must compact
/// successfully instead of returning `compact_no_progress`.
#[tokio::test]
async fn few_giant_messages_over_500k_tokens_compact_successfully() {
    let (base_url, requests) = spawn_scripted_sse_server(vec![sse_text_turn("short summary")]);
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = vec![
        assistant_tool_use("t1"),
        tool_result("t1", json!("x".repeat(2_100_000))),
        assistant_text("done"),
    ];
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);
    let tokens_before = estimate_tokens(engine.get_messages());
    assert!(
        tokens_before > 500_000,
        "fixture must exceed 500k estimated tokens, got {tokens_before}"
    );

    let result = engine
        .compact()
        .await
        .expect("token-aware compact must progress");
    let tokens_after = estimate_tokens(engine.get_messages());
    assert!(
        tokens_after < tokens_before,
        "{tokens_before} -> {tokens_after}"
    );
    assert_eq!(result.tokens_before, tokens_before);
    assert_eq!(result.tokens_after, tokens_after);
    assert_eq!(result.tokens_saved, tokens_before - tokens_after);
    assert_eq!(engine.get_messages().len(), 2, "boundary + retained tail");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

/// Regression: the split gate must use the calibrated TokenCounter budget, not
/// the crude chars/4 `estimate_tokens` (which undercounts CJK). A short CJK
/// history whose calibrated estimate is over threshold must still compact.
#[tokio::test]
async fn compact_uses_calibrated_token_counter_budget_for_cjk_history() {
    let (base_url, requests) = spawn_scripted_sse_server(vec![sse_text_turn("short summary")]);
    let dir = tempfile::tempdir().expect("tempdir");
    // Fewer messages than keep_recent, so only the over_budget gate can make
    // the split non-zero.
    let messages = vec![user_text(&"你".repeat(4_000)), assistant_text("tail")];
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);
    assert!(
        estimate_tokens(engine.get_messages()) < 140_000,
        "chars/4 estimate must undercount below the 200k*0.7 threshold"
    );
    engine
        .token_counter_arc()
        .lock()
        .await
        .calibrate(150_000, 0);

    let result = engine
        .compact()
        .await
        .expect("calibrated over-budget compact must progress");
    assert!(result.tokens_after < result.tokens_before);
    assert_eq!(engine.get_messages().len(), 2, "boundary + retained tail");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

/// Regression: `context_overflow_compact` must not report success when the
/// token-drop gate rejected the candidate and history was left untouched.
#[tokio::test]
async fn context_overflow_compact_reports_no_progress_when_history_untouched() {
    use crate::engine::compact::context_overflow_compact;
    use crate::engine::query_engine::loop_config::PerQueryParams;

    let dir = tempfile::tempdir().expect("tempdir");
    let messages = vec![user_text("only message")];
    let engine = engine_with(None, dir.path().to_path_buf(), messages);
    let config = QueryLoopConfig::from_engine(
        &engine,
        PerQueryParams {
            initial_budget: None,
        },
    )
    .await;
    let mut messages = engine.get_messages().to_vec();
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);

    context_overflow_compact(&mut messages, &tx, &config).await;

    assert_eq!(messages.len(), 1, "history must be left untouched");
    let mut chunks = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::AssistantChunk { content, .. } = event {
            chunks.push(content);
        }
    }
    assert!(
        chunks.iter().all(|c| !c.contains("Compaction complete")),
        "no-progress path must not claim compaction completed: {chunks:?}"
    );
    assert!(
        chunks.iter().any(|c| c.contains("no progress")),
        "expected a no-progress event, got {chunks:?}"
    );
}

/// Regression: a provider-reported context overflow forces the token-aware
/// split even when the crude estimate is below the threshold.
#[tokio::test]
async fn compact_messages_accepts_forced_over_budget_flag() {
    use crate::engine::compact::compact_messages;
    use crate::engine::query_engine::loop_config::PerQueryParams;

    let (base_url, requests) = spawn_scripted_sse_server(vec![sse_text_turn("short summary")]);
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = vec![user_text(&"x".repeat(4_000)), assistant_text("tail")];
    let engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);
    let config = QueryLoopConfig::from_engine(
        &engine,
        PerQueryParams {
            initial_budget: None,
        },
    )
    .await;
    let mut messages = engine.get_messages().to_vec();
    let (tx, _rx) = tokio::sync::mpsc::channel(8);

    compact_messages(&mut messages, tx, &config, 10, true)
        .await
        .expect("forced over-budget compact must split the short history");

    assert_eq!(messages.len(), 2, "boundary + retained tail");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

fn partial_text_prefix(text: &str) -> String {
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
    out
}

fn sse_error_after_partial() -> String {
    let mut out = partial_text_prefix("partial summary");
    out.push_str(&sse_frame(
        r#"{"type":"error","error":{"type":"api_error","message":"stream exploded"}}"#,
    ));
    out
}

/// Server that sends a 200 SSE header + `prefix` then holds the connection
/// open for `hold`, signalling once the prefix is flushed.
fn spawn_stall_sse_server(
    prefix: String,
    hold: std::time::Duration,
) -> (String, Arc<tokio::sync::Notify>) {
    use std::io::{Read, Write};
    let notify = Arc::new(tokio::sync::Notify::new());
    let worker = Arc::clone(&notify);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(headers.as_bytes());
            let _ = stream.write_all(prefix.as_bytes());
            let _ = stream.flush();
            worker.notify_one();
            std::thread::sleep(hold);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    (format!("http://{addr}"), notify)
}

fn fifteen_user_messages() -> Vec<Message> {
    (0..15).map(|i| user_text(&format!("m{i}"))).collect()
}

fn message_uuids(messages: &[Message]) -> Vec<String> {
    messages.iter().map(|m| m.uuid.clone()).collect()
}

/// Regression #1184: aborting mid-summary must fail the compact without
/// committing the partial text or the truncation placeholder.
#[tokio::test]
async fn compact_abort_mid_summary_leaves_history_untouched() {
    let (base_url, ready) = spawn_stall_sse_server(
        partial_text_prefix("partial summary"),
        std::time::Duration::from_secs(5),
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = fifteen_user_messages();
    let before = message_uuids(&messages);
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);
    let abort_tx = engine.abort_tx.clone();

    let handle = tokio::spawn(async move {
        let result = engine.compact().await;
        (engine, result)
    });
    ready.notified().await;
    abort_tx.send(true).unwrap();
    let (engine, result) = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
        .await
        .expect("aborted compact must terminate")
        .expect("task panicked");

    let err = result.expect_err("abort mid-summary must fail, not commit partial text");
    assert_eq!(err.code, "compact_aborted");
    assert_eq!(
        message_uuids(engine.get_messages()),
        before,
        "history must be left untouched"
    );
}

/// Regression #1184: a stream `Error` event mid-summary must fail the
/// compact without committing the partial text.
#[tokio::test]
async fn compact_stream_error_event_leaves_history_untouched() {
    let (base_url, _requests) = spawn_scripted_sse_server(vec![sse_error_after_partial()]);
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = fifteen_user_messages();
    let before = message_uuids(&messages);
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);

    let err = engine
        .compact()
        .await
        .expect_err("stream Error event must fail, not commit partial text");

    assert!(
        matches!(err.code.as_str(), "api_error" | "compact_failed"),
        "unexpected error code: {}",
        err.code
    );
    assert_eq!(
        message_uuids(engine.get_messages()),
        before,
        "history must be left untouched"
    );
}

/// Regression #1184: a summary stream that ends before `MessageStop`
/// (truncated answer) must fail instead of committing the partial text.
#[tokio::test]
async fn compact_eof_before_message_stop_leaves_history_untouched() {
    let (base_url, _requests) =
        spawn_scripted_sse_server(vec![partial_text_prefix("partial summary")]);
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = fifteen_user_messages();
    let before = message_uuids(&messages);
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);

    let err = engine
        .compact()
        .await
        .expect_err("EOF before MessageStop must fail, not commit partial text");

    assert_eq!(err.code, "compact_failed");
    assert_eq!(
        message_uuids(engine.get_messages()),
        before,
        "history must be left untouched"
    );
}

/// Regression #1184: the summary call has a wall-clock timeout
/// (`api_timeout_secs`); a stalled provider fails the compact instead of
/// wedging the turn, leaving history untouched.
#[tokio::test]
async fn compact_summary_timeout_leaves_history_untouched() {
    let (base_url, _ready) = spawn_stall_sse_server(
        partial_text_prefix("partial summary"),
        std::time::Duration::from_secs(5),
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = fifteen_user_messages();
    let before = message_uuids(&messages);
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);
    engine.config.api_timeout_secs = 1;

    let started = std::time::Instant::now();
    let err = engine
        .compact()
        .await
        .expect_err("stalled summary call must time out, not hang or commit partial text");

    assert_eq!(err.code, "compact_failed");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "timeout must fire well before the stall ends, took {:?}",
        started.elapsed()
    );
    assert_eq!(
        message_uuids(engine.get_messages()),
        before,
        "history must be left untouched"
    );
}

/// Regression #1184: an empty summary must fail instead of replacing
/// history with a truncation placeholder.
#[tokio::test]
async fn compact_empty_summary_leaves_history_untouched() {
    let (base_url, _requests) = spawn_scripted_sse_server(vec![sse_text_turn("")]);
    let dir = tempfile::tempdir().expect("tempdir");
    let messages = fifteen_user_messages();
    let before = message_uuids(&messages);
    let mut engine = engine_with(Some(base_url), dir.path().to_path_buf(), messages);

    let err = engine
        .compact()
        .await
        .expect_err("empty summary must fail instead of committing a placeholder");

    assert_eq!(err.code, "empty_summary");
    assert_eq!(
        message_uuids(engine.get_messages()),
        before,
        "history must be left untouched"
    );
}
