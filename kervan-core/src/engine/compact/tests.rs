//! Regression tests for #1184: no compaction path commits partial,
//! aborted, errored, or empty summaries.

use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::query_engine::{
    loop_config::PerQueryParams, EngineServices, MicroCompactConfig, QueryEngine,
    QueryEngineConfig, QueryLoopConfig, ThinkingConfig,
};
use crate::models::message::{ApiAssistantMessage, ApiUserMessage, ContentBlock};
use std::sync::Arc;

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

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Scripted Anthropic SSE server that drains each request body before
/// replying, so compaction prompts never race a connection reset.
fn spawn_scripted_sse_server(body: String) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test listener");
    let addr = listener.local_addr().expect("local addr");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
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
    format!("http://{addr}")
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

fn user_text(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: serde_json::Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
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

async fn loop_config_with(base_url: String) -> (QueryLoopConfig, tokio::sync::watch::Sender<bool>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let cwd = dir.path().to_path_buf();
    // The engine snapshots cwd-scoped caches at construction; keep the
    // directory alive for the config's lifetime.
    std::mem::forget(dir);
    let engine = QueryEngine::new(QueryEngineConfig {
        cwd,
        tool_registry: None,
        tools: vec![],
        excluded_tools: vec![],
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: Some(base_url),
            max_retries: Some(0),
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
        max_retries_per_model: 0,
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
    });
    let mut config = QueryLoopConfig::from_engine(
        &engine,
        PerQueryParams {
            initial_budget: None,
        },
    )
    .await;
    let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    config.abort_rx = abort_rx;
    (config, abort_tx)
}

fn uuids(messages: &[Message]) -> Vec<String> {
    messages.iter().map(|m| m.uuid.clone()).collect()
}

fn two_message_history() -> Vec<Message> {
    vec![user_text(&"x".repeat(4_000)), assistant_text("tail")]
}

#[tokio::test]
async fn compact_messages_abort_mid_summary_leaves_history_untouched() {
    let (base_url, ready) = spawn_stall_sse_server(
        partial_text_prefix("partial summary"),
        std::time::Duration::from_secs(5),
    );
    let messages = two_message_history();
    let before = uuids(&messages);
    let (config, abort_tx) = loop_config_with(base_url).await;
    let (tx, _rx) = mpsc::channel(8);

    let handle = tokio::spawn(async move {
        let mut msgs = messages;
        let result = compact_messages(&mut msgs, tx, &config, 10, true).await;
        (msgs, result)
    });
    ready.notified().await;
    abort_tx.send(true).unwrap();
    let (msgs, result) = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
        .await
        .expect("aborted compact must terminate")
        .expect("task panicked");

    let err = result.expect_err("abort mid-summary must fail, not commit partial text");
    assert_eq!(err.code, "compact_aborted");
    assert_eq!(uuids(&msgs), before, "history must be left untouched");
}

#[tokio::test]
async fn compact_messages_stream_error_event_leaves_history_untouched() {
    let base_url = spawn_scripted_sse_server(sse_error_after_partial());
    let messages = two_message_history();
    let before = uuids(&messages);
    let (config, _abort_tx) = loop_config_with(base_url).await;
    let (tx, _rx) = mpsc::channel(8);
    let mut msgs = messages;

    let err = compact_messages(&mut msgs, tx, &config, 10, true)
        .await
        .expect_err("stream Error event must fail, not commit partial text");

    assert!(
        matches!(err.code.as_str(), "api_error" | "compact_failed"),
        "unexpected error code: {}",
        err.code
    );
    assert_eq!(uuids(&msgs), before, "history must be left untouched");
}

#[tokio::test]
async fn compact_messages_empty_summary_leaves_history_untouched() {
    let base_url = spawn_scripted_sse_server(sse_text_turn(""));
    let messages = two_message_history();
    let before = uuids(&messages);
    let (config, _abort_tx) = loop_config_with(base_url).await;
    let (tx, _rx) = mpsc::channel(8);
    let mut msgs = messages;

    let err = compact_messages(&mut msgs, tx, &config, 10, true)
        .await
        .expect_err("empty summary must fail instead of committing a placeholder");

    assert_eq!(err.code, "empty_summary");
    assert_eq!(uuids(&msgs), before, "history must be left untouched");
}

#[tokio::test]
async fn context_overflow_compact_abort_restores_history_and_returns_aborted() {
    let (base_url, ready) = spawn_stall_sse_server(
        partial_text_prefix("partial summary"),
        std::time::Duration::from_secs(5),
    );
    let original = vec![
        user_text("one"),
        user_text("two"),
        assistant_text("three"),
        user_text("prompt"),
    ];
    let before = uuids(&original);
    let (config, abort_tx) = loop_config_with(base_url).await;
    let (tx, mut rx) = mpsc::channel(8);

    let handle = tokio::spawn(async move {
        let mut msgs = original;
        let outcome = context_overflow_compact(&mut msgs, &tx, &config).await;
        (msgs, outcome)
    });
    ready.notified().await;
    abort_tx.send(true).unwrap();
    let (msgs, outcome) = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
        .await
        .expect("aborted overflow compact must terminate")
        .expect("task panicked");

    assert_eq!(outcome, OverflowCompactOutcome::Aborted);
    assert_eq!(
        uuids(&msgs),
        before,
        "abort must restore the popped prompt and leave history untouched"
    );
    let mut chunks = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::AssistantChunk { content, .. } = event {
            chunks.push(content);
        }
    }
    assert!(
        chunks.iter().any(|c| c.contains("aborted")),
        "expected an aborted chunk, got {chunks:?}"
    );
    assert!(
        chunks.iter().all(|c| !c.contains("Compaction complete")),
        "abort must not claim compaction completed: {chunks:?}"
    );
}

/// (#1184 review) With a trailing assistant message after the prompt, the
/// abort restore must preserve the original user-then-assistant order.
#[tokio::test]
async fn context_overflow_compact_abort_restores_trailing_assistant_order() {
    let (base_url, ready) = spawn_stall_sse_server(
        partial_text_prefix("partial summary"),
        std::time::Duration::from_secs(5),
    );
    let original = vec![
        user_text("one"),
        user_text("two"),
        assistant_text("three"),
        user_text("prompt"),
        assistant_text("trailing"),
    ];
    let before = uuids(&original);
    let (config, abort_tx) = loop_config_with(base_url).await;
    let (tx, _rx) = mpsc::channel(8);

    let handle = tokio::spawn(async move {
        let mut msgs = original;
        let outcome = context_overflow_compact(&mut msgs, &tx, &config).await;
        (msgs, outcome)
    });
    ready.notified().await;
    abort_tx.send(true).unwrap();
    let (msgs, outcome) = tokio::time::timeout(std::time::Duration::from_secs(10), handle)
        .await
        .expect("aborted overflow compact must terminate")
        .expect("task panicked");

    assert_eq!(outcome, OverflowCompactOutcome::Aborted);
    assert_eq!(
        uuids(&msgs),
        before,
        "abort must restore prompt and trailing assistant in original order"
    );
}
