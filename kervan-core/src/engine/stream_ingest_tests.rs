use super::*;

// Regression (issue #415, defect 1): a non-empty unparseable buffer must
// classify as Malformed — the old code silently substituted `{}` and the
// tool ran with no arguments.
#[test]
fn malformed_tool_input_is_reported_not_swallowed() {
    // Full input pre-seeded in content_block_start + appended deltas:
    // valid halves that concatenate into invalid JSON.
    let buffer = r#"{"command":"ls"}{"command":"rm -rf /"}"#;
    match parse_tool_input_json(buffer) {
        ToolInputJson::Malformed(err) => assert!(!err.is_empty()),
        other => panic!("expected Malformed, got {:?}", other),
    }
}

#[test]
fn empty_and_whitespace_buffers_are_empty() {
    assert!(matches!(parse_tool_input_json(""), ToolInputJson::Empty));
    assert!(matches!(
        parse_tool_input_json("   \n  "),
        ToolInputJson::Empty
    ));
}

#[test]
fn valid_json_parses() {
    match parse_tool_input_json(r#"{"path": "a.txt", "n": 3}"#) {
        ToolInputJson::Parsed(v) => {
            assert_eq!(v["path"], "a.txt");
            assert_eq!(v["n"], 3);
        }
        other => panic!("expected Parsed, got {:?}", other),
    }
}

#[test]
fn truncated_delta_stream_is_malformed() {
    // Stream cut off mid-JSON (e.g. error before block stop).
    assert!(matches!(
        parse_tool_input_json(r#"{"file_path": "x.txt", "limit":"#),
        ToolInputJson::Malformed(_)
    ));
}

#[test]
fn snippet_is_bounded() {
    let long = "x".repeat(500);
    let snippet = tool_input_snippet(&long);
    assert!(snippet.chars().count() <= 201);
    assert!(snippet.ends_with('…'));
}

use crate::api::openai_client::OpenAiSseStream;
use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::query_engine::{AdaptiveCompactTracker, MicroCompactConfig, ThinkingConfig};
use bytes::Bytes;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

fn make_test_config() -> QueryLoopConfig {
    let (_abort_tx, abort_rx) = watch::channel(false);
    QueryLoopConfig {
        expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test".to_string(),
            base_url: None,
            api_path: None,
        })),
        tools: vec![],
        model: "test-model".to_string(),
        max_turns: None,
        cwd: PathBuf::from("/tmp"),
        custom_system_prompt: None,
        append_system_prompt: None,
        project_instructions: None,
        git_info: None,
        thinking_config: ThinkingConfig::Disabled,
        abort_rx,
        session_id: None,
        fallback_models: vec![],
        max_retries_per_model: 2,
        token_counter: Arc::new(tokio::sync::Mutex::new(
            crate::engine::token_counter::TokenCounter::new(200_000, 0.7),
        )),
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: None,
        compact_fail_count: 0,
        recent_messages_for_rules: vec![],
        file_cache: None,
        tool_result_store: None,
        initial_budget: None,
        cached_rules_raw: vec![],
        adaptive_compact: AdaptiveCompactTracker::new(),
        tool_health: Arc::new(crate::engine::tool_health::ToolHealthTracker::new()),
        permission: None,
        telemetry: None,
        evolution: None,
        max_budget_usd: None,
        max_tokens_budget: None,
        max_tokens: 16_384,
        micro_compact: MicroCompactConfig::default(),
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        sessions_dir: None,
        api_timeout_secs: 300,
        locality: crate::tools::trait_def::ExecutionLocality::Local,
        caller_node_urn: None,
    }
}

fn openai_stream(frames: &[&str]) -> UnifiedStream {
    let items: Vec<Result<Bytes, reqwest::Error>> = frames
        .iter()
        .map(|f| Ok(Bytes::from(format!("{f}\n\n"))))
        .collect();
    UnifiedStream::OpenAi(OpenAiSseStream::new(futures::stream::iter(items)))
}

const PARTIAL_FRAME: &str =
    r#"data: {"choices":[{"delta":{"content":"partial answer"},"finish_reason":null}]}"#;

/// Regression (issue #560): an OpenAI-compatible stream that emits text
/// then closes without `[DONE]` must be classified as a retryable
/// truncation, never as a completed turn.
#[tokio::test]
async fn bare_eof_without_done_is_retryable_truncation() {
    let stream = openai_stream(&[PARTIAL_FRAME]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::RetryableError(err) => {
            assert_eq!(err.code, "stream_truncated");
            assert_eq!(
                err.details
                    .as_ref()
                    .and_then(|d| d.get("partial_output"))
                    .and_then(|v| v.as_bool()),
                Some(true),
                "text was already streamed, so a retry must not duplicate it"
            );
        }
        StreamIngest::Continue(_) => panic!("bare EOF reported as Complete"),
        StreamIngest::Aborted => panic!("bare EOF reported as Aborted"),
        StreamIngest::Fatal(_) => panic!("bare EOF reported as Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// A mid-stream provider error chunk (OpenRouter-style top-level
/// `error` on a 200 stream) before any output must be retryable —
/// the caller replays the turn — and must not consume the user
/// message from history while doing so.
#[tokio::test]
async fn mid_stream_provider_error_before_output_is_retryable() {
    let stream = openai_stream(&[
        r#"data: {"error":{"message":"upstream exploded","code":502},"choices":[]}"#,
    ]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages = vec![Message {
        uuid: "u1".to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: crate::models::message::ApiUserMessage {
                role: "user".to_string(),
                content: Value::String("hello".to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }];
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::RetryableError(err) => {
            assert_eq!(err.code, "stream_error");
            assert!(
                err.message.contains("upstream exploded"),
                "provider message must survive: {}",
                err.message
            );
            assert_eq!(
                err.details
                    .as_ref()
                    .and_then(|d| d.get("partial_output"))
                    .and_then(|v| v.as_bool()),
                Some(false)
            );
        }
        StreamIngest::Continue(_) => panic!("provider error reported as Complete"),
        StreamIngest::Aborted => panic!("provider error reported as Aborted"),
        StreamIngest::Fatal(_) => panic!("provider error before output reported as Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
    assert_eq!(messages.len(), 1, "retryable error must keep the user turn");
}

/// The same provider error after text already streamed stays fatal:
/// retrying would stream a second, complete answer after the
/// partial one (#560).
#[tokio::test]
async fn mid_stream_provider_error_after_output_is_fatal() {
    let stream = openai_stream(&[
        PARTIAL_FRAME,
        r#"data: {"error":{"message":"upstream exploded","code":502},"choices":[]}"#,
    ]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Fatal(err) => {
            assert!(err.message.contains("upstream exploded"), "{}", err.message);
        }
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
        StreamIngest::Continue(_) => panic!("provider error reported as Complete"),
        StreamIngest::Aborted => panic!("provider error reported as Aborted"),
        StreamIngest::RetryableError(_) => {
            panic!("provider error after output reported as retryable")
        }
    }
}

/// The real `[DONE]` sentinel must still yield a completed turn.
#[tokio::test]
async fn real_done_yields_complete_turn() {
    let stream = openai_stream(&[PARTIAL_FRAME, "data: [DONE]"]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => assert_eq!(turn.content_blocks.len(), 1),
        StreamIngest::RetryableError(_) => panic!("real [DONE] reported as truncated"),
        StreamIngest::Aborted => panic!("real [DONE] reported as Aborted"),
        StreamIngest::Fatal(_) => panic!("real [DONE] reported as Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// (#1055) OpenRouter `reasoning_details` entries must land on
/// the ingested thinking block verbatim — text entry with
/// signature, and encrypted-only entry with no readable text.
#[tokio::test]
async fn reasoning_details_survive_ingest_onto_thinking_block() {
    let frame = r#"data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.text","text":"step by step","signature":"sig-9"},{"type":"reasoning.encrypted","data":"gAAAA"}]},"finish_reason":null}]}"#;
    let stream = openai_stream(&[frame, "data: [DONE]"]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 1);
            match &turn.content_blocks[0] {
                ContentBlock::Thinking {
                    thinking,
                    reasoning_details,
                    signature,
                } => {
                    assert_eq!(thinking, "step by step");
                    assert_eq!(signature, &None, "OpenAI path carries no signature");
                    let details = reasoning_details.as_ref().expect("details preserved");
                    assert_eq!(details[0]["signature"], "sig-9");
                    assert_eq!(details[1]["data"], "gAAAA");
                }
                other => panic!("expected thinking block, got {other:?}"),
            }
        }
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// (#1055) Anthropic `signature_delta` must land on the ingested
/// thinking block. Anthropic sends exactly one per block, just
/// before `content_block_stop`, carrying the full signature in
/// the delta's `signature` field; capture is a SET (a repeat
/// delta replaces, matching the documented single-delta shape),
/// pinned by the stale first delta below.
#[tokio::test]
async fn signature_delta_lands_on_thinking_block() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ),
        sse(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan"}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"stale"}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig-final"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 1);
            match &turn.content_blocks[0] {
                ContentBlock::Thinking {
                    thinking,
                    reasoning_details,
                    signature,
                } => {
                    assert_eq!(thinking, "plan");
                    assert_eq!(reasoning_details, &None);
                    assert_eq!(
                        signature.as_deref(),
                        Some("sig-final"),
                        "signature_delta sets (last delta wins)"
                    );
                }
                other => panic!("expected thinking block, got {other:?}"),
            }
        }
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

#[cfg(test)]
#[path = "stream_ingest/tests/signature_tests.rs"]
mod signature_tests;
/// Regression: an encrypted `reasoning_details` delta that arrives
/// AFTER the tool-call block has started (opencode-go wire order:
/// text, tool_calls, reasoning_details, more tool arguments) must not
/// drop the tool call. The translator opens a thinking block while
/// the tool block is still open; ingest used to key finalization off
/// a single current-block-type, so the thinking stop cleared the
/// type and the later tool stop matched nothing — the turn ended
/// with stop_reason=tool_use but no ToolUse block, and the model
/// appeared to stall after promising a tool call. The encrypted-only
/// delta must also not surface as an empty ThinkingChunk (web UI
/// renders it as "Thinking... (0 tok)").
#[tokio::test]
async fn interleaved_reasoning_detail_does_not_drop_tool_call() {
    let frames = [
        r#"data: {"choices":[{"delta":{"content":"Checking now."},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"Shell","arguments":""}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.encrypted","data":"gAAAA","format":"openai-responses-v1","id":"rs_1","index":0}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"command\":\"echo hi\"}"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "data: [DONE]",
    ];
    let stream = openai_stream(&frames);
    let (tx, mut rx) = mpsc::channel(64);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    let turn = match result {
        StreamIngest::Continue(turn) => turn,
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    };
    let tool = turn
        .content_blocks
        .iter()
        .find_map(|b| match b {
            ContentBlock::ToolUse { name, input, .. } => Some((name.clone(), input.clone())),
            _ => None,
        })
        .expect("tool call must survive an interleaved reasoning_details delta");
    assert_eq!(tool.0, "Shell");
    assert_eq!(tool.1["command"], "echo hi");
    assert!(
        turn.content_blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { .. })),
        "preamble text must survive too: {:?}",
        turn.content_blocks
    );
    assert!(
        turn.content_blocks.iter().any(|b| matches!(
            b,
            ContentBlock::Thinking {
                reasoning_details: Some(_),
                ..
            }
        )),
        "encrypted reasoning detail must survive: {:?}",
        turn.content_blocks
    );
    while let Ok(event) = rx.try_recv() {
        if let EngineEvent::ThinkingChunk { content } = event {
            assert!(
                !content.is_empty(),
                "encrypted-only reasoning must not emit an empty ThinkingChunk"
            );
        }
    }
}

/// Parallel tool calls stream interleaved by tool index; each call's
/// arguments must accumulate into its own block (index-routed), not
/// into whichever call started last.
#[tokio::test]
async fn parallel_tool_calls_accumulate_by_index() {
    let frames = [
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"Shell","arguments":""}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","type":"function","function":{"name":"Read","arguments":""}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"command\":\"echo a\"}"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"{\"path\":\"x.txt\"}"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "data: [DONE]",
    ];
    let stream = openai_stream(&frames);
    let (tx, _rx) = mpsc::channel(64);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    let turn = match result {
        StreamIngest::Continue(turn) => turn,
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    };
    let tools: Vec<(&String, &Value)> = turn
        .content_blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolUse { name, input, .. } => Some((name, input)),
            _ => None,
        })
        .collect();
    assert_eq!(
        tools.len(),
        2,
        "both parallel calls survive: {:?}",
        turn.content_blocks
    );
    assert_eq!(tools[0].0, "Shell");
    assert_eq!(tools[0].1["command"], "echo a");
    assert_eq!(tools[1].0, "Read");
    assert_eq!(tools[1].1["path"], "x.txt");
}

/// A single delta carrying text, an encrypted `reasoning_details`
/// entry and the first tool-call chunk (OpenRouter-style combined
/// chunk) must keep all three blocks: the translator opens thinking
/// over the still-open text block and closes both before the tool
/// block starts.
#[tokio::test]
async fn combined_delta_keeps_text_thinking_and_tool() {
    let frames = [
        r#"data: {"choices":[{"delta":{"content":"Checking.","reasoning_details":[{"type":"reasoning.encrypted","data":"gAAAA"}],"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"Shell","arguments":"{\"command\":\"echo hi\"}"}}]},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "data: [DONE]",
    ];
    let stream = openai_stream(&frames);
    let (tx, _rx) = mpsc::channel(64);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    let turn = match result {
        StreamIngest::Continue(turn) => turn,
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    };
    assert!(
        turn.content_blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text } if text == "Checking.")),
        "text survives: {:?}",
        turn.content_blocks
    );
    assert!(
        turn.content_blocks.iter().any(|b| matches!(
            b,
            ContentBlock::ToolUse { name, input, .. } if name == "Shell" && input["command"] == "echo hi"
        )),
        "tool call survives: {:?}",
        turn.content_blocks
    );
    assert!(
        turn.content_blocks.iter().any(|b| matches!(
            b,
            ContentBlock::Thinking {
                reasoning_details: Some(_),
                ..
            }
        )),
        "encrypted thinking survives: {:?}",
        turn.content_blocks
    );
}

/// A block still open when `message_stop` arrives (a gateway that
/// omits its `content_block_stop`) must be finalized in start order,
/// not dropped — otherwise a complete tool call vanishes the same
/// way #1078's interleaved call did.
#[tokio::test]
async fn unstopped_tool_block_survives_message_stop() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ),
        sse(
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool_1","name":"Shell","input":{}}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"echo hi\"}"}}"#,
        ),
        sse(
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        ),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(64);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 1, "{:?}", turn.content_blocks);
            match &turn.content_blocks[0] {
                ContentBlock::ToolUse { name, input, .. } => {
                    assert_eq!(name, "Shell");
                    assert_eq!(input["command"], "echo hi");
                }
                other => panic!("expected tool_use block, got {other:?}"),
            }
        }
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// An encrypted-only `reasoning_details` delta carries no readable
/// output: a stream truncated right after it must still report
/// `partial_output=false`, so the retry is not blocked by output
/// the user never saw (#560 accounting, #1078).
#[tokio::test]
async fn encrypted_only_delta_does_not_count_as_emitted_output() {
    let frame = r#"data: {"choices":[{"delta":{"reasoning_details":[{"type":"reasoning.encrypted","data":"gAAAA"}]},"finish_reason":null}]}"#;
    let stream = openai_stream(&[frame]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::RetryableError(err) => {
            assert_eq!(err.code, "stream_truncated");
            assert_eq!(
                err.details
                    .as_ref()
                    .and_then(|d| d.get("partial_output"))
                    .and_then(|v| v.as_bool()),
                Some(false),
                "encrypted-only reasoning must not count as emitted output"
            );
        }
        StreamIngest::Continue(_) => panic!("bare EOF reported as Continue"),
        StreamIngest::Aborted => panic!("bare EOF reported as Aborted"),
        StreamIngest::Fatal(_) => panic!("bare EOF reported as Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// (#1080) An empty `text_delta` is not emitted output: a stream
/// truncated right after it must report `partial_output=false`,
/// mirroring the encrypted-only thinking guard (#560 accounting).
#[tokio::test]
async fn empty_text_delta_does_not_count_as_emitted_output() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":""}}"#),
    ];
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::RetryableError(err) => {
            assert_eq!(
                err.details
                    .as_ref()
                    .and_then(|d| d.get("partial_output"))
                    .and_then(|v| v.as_bool()),
                Some(false),
                "empty text delta must not count as emitted output"
            );
        }
        StreamIngest::Continue(_) => panic!("bare EOF reported as Continue"),
        StreamIngest::Aborted => panic!("bare EOF reported as Aborted"),
        StreamIngest::Fatal(_) => panic!("bare EOF reported as Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// (#1080) A start-less `input_json_delta` must not synthesize an
/// executable tool block: the phantom `ToolUse { id: "", name: "" }`
/// is dropped loudly at finalize instead of failing at tool
/// resolution.
#[tokio::test]
async fn startless_input_json_delta_phantom_tool_block_is_dropped() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"x\":1}"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
        ),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    // (#1183) The dropped phantom surfaces as a fatal ingest error, never a
    // silent Continue/Complete with no tool call.
    match result {
        StreamIngest::Fatal(err) => {
            assert_eq!(err.code, "dropped_tool_call");
            assert!(err.message.contains("phantom"), "{}", err.message);
        }
        StreamIngest::Continue(turn) => panic!(
            "phantom tool block must surface as error, got Continue {:?}",
            turn.content_blocks
        ),
        StreamIngest::RetryableError(_) => panic!("expected Fatal, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Fatal, got Aborted"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

/// (#1075) `reasoning_details` accumulation is capped per thinking
/// block so a provider streaming unbounded entries cannot grow
/// the persisted block without limit; the first entries survive.
#[tokio::test]
async fn reasoning_details_accumulation_is_capped() {
    let entries: Vec<String> = (0..70)
        .map(|i| format!(r#"{{"type":"reasoning.encrypted","data":"e{i}"}}"#))
        .collect();
    let frame = format!(
        r#"data: {{"choices":[{{"delta":{{"reasoning_details":[{}]}},"finish_reason":null}}]}}"#,
        entries.join(",")
    );
    let stream = openai_stream(&[&frame, "data: [DONE]"]);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    match result {
        StreamIngest::Continue(turn) => {
            let thinking = turn
                .content_blocks
                .iter()
                .find_map(|b| match b {
                    ContentBlock::Thinking {
                        reasoning_details, ..
                    } => reasoning_details.as_ref(),
                    _ => None,
                })
                .expect("thinking block with details");
            assert_eq!(
                thinking.as_array().unwrap().len(),
                MAX_REASONING_DETAIL_ENTRIES,
                "details must truncate at the ingest cap"
            );
        }
        StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
        StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
        StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        StreamIngest::Timeout { .. } => panic!("unexpected timeout"),
    }
}

fn anthropic_stream(frames: &[String]) -> UnifiedStream {
    let items: Vec<Result<Bytes, reqwest::Error>> = frames
        .iter()
        .map(|f| Ok(Bytes::from(format!("{f}\n\n"))))
        .collect();
    UnifiedStream::Anthropic(crate::api::anthropic_client::SseStream::new(
        futures::stream::iter(items),
    ))
}

fn sse(payload: &str) -> String {
    format!("data: {payload}")
}

/// Regression (#640): message_delta usage is cumulative for the message
/// and message_start carries only a seed — the accumulated totals must
/// equal the final delta (plus the prompt-side input counts), not the
/// sum of both events.
#[tokio::test]
async fn message_start_seed_is_not_double_counted_with_delta_usage() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":100,"output_tokens":2,"cache_read_input_tokens":10}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        // First delta: cumulative output for the message so far.
        sse(
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":30}}"#,
        ),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(64);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;
    assert!(matches!(result, StreamIngest::Continue(_)));

    assert_eq!(usage.input_tokens, 100, "prompt-side input from start");
    assert_eq!(
        usage.cache_read_input_tokens,
        Some(10),
        "prompt-side cache read from start"
    );
    assert_eq!(
        usage.output_tokens, 30,
        "output equals the final cumulative delta, seed not added (#640)"
    );
}

/// Regression (#640): repeated cumulative deltas extend the total rather
/// than adding on top of it (a provider may emit several message_delta
/// usage updates; each is cumulative for the message).
#[tokio::test]
async fn repeated_cumulative_deltas_replace_rather_than_stack() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":50,"output_tokens":3}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(r#"{"type":"message_delta","delta":{},"usage":{"output_tokens":30}}"#),
        sse(
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":48}}"#,
        ),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(64);
    let mut messages: Vec<Message> = Vec::new();
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();

    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = ingest_stream_events(
        anthropic_stream(&frames),
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;
    assert!(matches!(result, StreamIngest::Continue(_)));

    assert_eq!(usage.input_tokens, 50);
    assert_eq!(
        usage.output_tokens, 48,
        "the final cumulative delta wins; seed and earlier deltas are not stacked (#640)"
    );
}

/// (#1167) A stream that sends headers and then nothing hits the body
/// ceiling inside ingest: Timeout with no TTFT and no terminal event.
#[tokio::test]
async fn stream_timeout_before_first_token_returns_timeout_without_ttft() {
    let stream = UnifiedStream::OpenAi(OpenAiSseStream::new(futures::stream::pending::<
        Result<Bytes, reqwest::Error>,
    >()));
    let (tx, mut rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let mut config = make_test_config();
    config.api_timeout_secs = 1;
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();
    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            &mut timing,
        ),
    )
    .await
    .expect("timeout ceiling must fire");
    match result {
        StreamIngest::Timeout { first_token_ms } => assert_eq!(first_token_ms, None),
        _ => panic!("expected Timeout, got no timeout"),
    }
    assert_eq!(timing.first_token_ms, None);
    assert!(
        rx.try_recv().is_err(),
        "timeout must not emit a terminal event; query_loop owns Error/Result"
    );
}

/// (#1167) A stream that emitted a token before stalling returns Timeout
/// carrying the TTFT already observed so the terminal row keeps it.
#[tokio::test]
async fn stream_timeout_after_token_preserves_first_token_ms() {
    let token = Ok(Bytes::from(format!("{PARTIAL_FRAME}\n\n")));
    let stream = UnifiedStream::OpenAi(OpenAiSseStream::new(
        futures::stream::iter(vec![token]).chain(futures::stream::pending()),
    ));
    let (tx, _rx) = mpsc::channel(16);
    let mut messages: Vec<Message> = Vec::new();
    let mut config = make_test_config();
    config.api_timeout_secs = 1;
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();
    let mut timing = StreamTiming::start(std::time::Instant::now());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            &mut timing,
        ),
    )
    .await
    .expect("timeout ceiling must fire");
    match result {
        StreamIngest::Timeout { first_token_ms } => {
            assert!(first_token_ms.is_some(), "token arrived before timeout");
            assert_eq!(first_token_ms, timing.first_token_ms);
        }
        _ => panic!("expected Timeout, got no timeout"),
    }
    assert!(timing.events_seen >= 1);
}

fn user_turn(text: &str) -> Message {
    Message {
        uuid: "u1".to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: crate::models::message::ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

async fn reqwest_failure() -> reqwest::Error {
    reqwest::Client::new()
        .get("not a valid url")
        .send()
        .await
        .expect_err("invalid URL must fail before any network I/O")
}

fn anthropic_stream_then_error(frames: &[String], error: reqwest::Error) -> UnifiedStream {
    let mut items: Vec<Result<Bytes, reqwest::Error>> = frames
        .iter()
        .map(|f| Ok(Bytes::from(format!("{f}\n\n"))))
        .collect();
    items.push(Err(error));
    UnifiedStream::Anthropic(crate::api::anthropic_client::SseStream::new(
        futures::stream::iter(items),
    ))
}

/// A fatal transport error after a text delta but before the block is
/// stopped leaves `assistant_content_blocks` empty: the unanswered user
/// prompt must be popped so the next request does not carry two user turns.
#[tokio::test]
async fn fatal_stream_error_before_block_finalization_pops_user_prompt() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}"#,
        ),
    ];
    let stream = anthropic_stream_then_error(&frames, reqwest_failure().await);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages = vec![user_turn("hello")];
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();
    let mut timing = StreamTiming::start(std::time::Instant::now());

    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    assert!(matches!(result, StreamIngest::Fatal(_)));
    assert!(
        messages.is_empty(),
        "fatal error with no finalized assistant content must pop the user prompt"
    );
}

/// A fatal transport error after a finalized content block keeps the user
/// prompt: the assistant already has accumulated content for the history.
#[tokio::test]
async fn fatal_stream_error_after_finalized_block_keeps_user_prompt() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":0}"#),
    ];
    let stream = anthropic_stream_then_error(&frames, reqwest_failure().await);
    let (tx, _rx) = mpsc::channel(16);
    let mut messages = vec![user_turn("hello")];
    let config = make_test_config();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();
    let mut timing = StreamTiming::start(std::time::Instant::now());

    let result = ingest_stream_events(
        stream,
        &mut messages,
        &tx,
        &config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await;

    assert!(matches!(result, StreamIngest::Fatal(_)));
    assert_eq!(
        messages.len(),
        1,
        "fatal error after finalized assistant content must keep the user prompt"
    );
}

/// (#1314) Capture lifecycle WARN messages emitted while a future runs,
/// without installing a global tracing subscriber.
async fn capture_warns<F: std::future::Future>(future: F) -> (F::Output, Vec<String>) {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::Layer;

    #[derive(Clone, Default)]
    struct WarnCollector(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    struct MessageVisitor<'a>(&'a mut String);
    impl tracing::field::Visit for MessageVisitor<'_> {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                use std::fmt::Write as _;
                let _ = write!(self.0, "{value:?}");
            }
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for WarnCollector {
        fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
            if *event.metadata().level() != tracing::Level::WARN {
                return;
            }
            let mut msg = String::new();
            event.record(&mut MessageVisitor(&mut msg));
            self.0.lock().unwrap().push(msg);
        }
    }

    let collector = WarnCollector::default();
    let subscriber = tracing_subscriber::registry().with(collector.clone());
    let output = future.with_subscriber(subscriber).await;
    let warns = collector.0.lock().unwrap().clone();
    (output, warns)
}

async fn ingest_with(
    stream: UnifiedStream,
    config: &QueryLoopConfig,
    tx: &mpsc::Sender<EngineEvent>,
) -> StreamIngest {
    let mut messages: Vec<Message> = Vec::new();
    let mut usage = Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: None,
        cache_read_input_tokens: None,
    };
    let mut cost = CostTracker::new();
    let mut timing = StreamTiming::start(std::time::Instant::now());
    ingest_stream_events(
        stream,
        &mut messages,
        tx,
        config,
        &mut usage,
        &mut cost,
        &mut timing,
    )
    .await
}

fn tool_turn_frames(delta_payloads: &[&str]) -> Vec<String> {
    let mut frames = vec![sse(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
    )];
    frames.push(sse(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool_1","name":"Shell","input":{}}}"#,
    ));
    for payload in delta_payloads {
        frames.push(sse(&format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"input_json_delta","partial_json":{payload}}}}}"#
        )));
    }
    frames.push(sse(r#"{"type":"content_block_stop","index":0}"#));
    frames.push(sse(
        r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}"#,
    ));
    frames.push(sse(r#"{"type":"message_stop"}"#));
    frames
}

/// (#1183) A malformed-only tool stream must surface as a fatal ingest
/// error (with a visible Error event), never Continue -> Complete.
#[tokio::test]
async fn malformed_only_tool_call_is_fatal_not_complete() {
    let frames = tool_turn_frames(&[r#""{\"command\":""#]);
    let (tx, mut rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => {
            assert_eq!(err.code, "dropped_tool_call");
            assert!(err.message.contains("Shell"), "{}", err.message);
            assert!(err.message.contains("malformed"), "{}", err.message);
        }
        other => panic!(
            "malformed-only stream must be Fatal, got {}",
            fmt_ingest(&other)
        ),
    }
    match rx.try_recv() {
        Ok(EngineEvent::Error(err)) => assert_eq!(err.code, "dropped_tool_call"),
        other => panic!("expected visible Error event, got {other:?}"),
    }
}

/// (#1183) A tool call whose start carried no `input` at all and whose
/// buffer stayed empty is dropped as an error, never pushed and executed
/// with fabricated `{}` arguments.
#[tokio::test]
async fn empty_input_tool_call_is_fatal_not_executed_as_empty_object() {
    let mut frames = tool_turn_frames(&[]);
    frames[1] = sse(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool_1","name":"Shell"}}"#,
    );
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => {
            assert_eq!(err.code, "dropped_tool_call");
            assert!(err.message.contains("empty input_json"), "{}", err.message);
        }
        StreamIngest::Continue(turn) => panic!(
            "empty-input call must not continue (fabricated {{}}), got {:?}",
            turn.content_blocks
        ),
        other => panic!("expected Fatal, got {}", fmt_ingest(&other)),
    }
}

/// (#1183 review) A start block declaring `input: {}` with no delta is a
/// legitimate provider no-arg call (the OpenAI adapter's `arguments: ""`
/// shape): it executes with the provider-supplied `{}`, not a fatal drop.
#[tokio::test]
async fn start_declared_empty_input_no_delta_still_executes() {
    let frames = tool_turn_frames(&[]);
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 1);
            match &turn.content_blocks[0] {
                ContentBlock::ToolUse { name, input, .. } => {
                    assert_eq!(name, "Shell");
                    assert_eq!(*input, Value::Object(serde_json::Map::new()));
                }
                other => panic!("expected tool_use, got {other:?}"),
            }
        }
        other => panic!("expected Continue, got {}", fmt_ingest(&other)),
    }
}

/// (#1183) An explicit `{}` buffer is a legitimate no-arg call: it parses
/// and executes. Only the empty buffer is dropped.
#[tokio::test]
async fn explicit_empty_object_tool_input_still_executes() {
    let frames = tool_turn_frames(&[r#""{}""#]);
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Continue(turn) => {
            assert_eq!(turn.content_blocks.len(), 1);
            match &turn.content_blocks[0] {
                ContentBlock::ToolUse { name, input, .. } => {
                    assert_eq!(name, "Shell");
                    assert_eq!(*input, Value::Object(serde_json::Map::new()));
                }
                other => panic!("expected tool_use, got {other:?}"),
            }
        }
        other => panic!("expected Continue, got {}", fmt_ingest(&other)),
    }
}

/// (#1183) A text block past the per-block cap errors out fatally instead
/// of accumulating without bound.
#[tokio::test]
async fn text_block_over_cap_is_fatal() {
    let big = "x".repeat(MAX_TEXT_BLOCK_BYTES + 1);
    let frames = vec![
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(&format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{big}"}}}}"#
        )),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => assert_eq!(err.code, "stream_too_large"),
        other => panic!("expected Fatal overflow, got {}", fmt_ingest(&other)),
    }
}

/// (#1183) More open blocks than the cap errors out fatally.
#[tokio::test]
async fn open_blocks_over_cap_is_fatal() {
    let mut frames = vec![sse(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
    )];
    for i in 0..=MAX_OPEN_BLOCKS {
        frames.push(sse(&format!(
            r#"{{"type":"content_block_start","index":{i},"content_block":{{"type":"text"}}}}"#
        )));
    }
    frames.push(sse(r#"{"type":"message_stop"}"#));
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => assert_eq!(err.code, "stream_too_large"),
        other => panic!("expected Fatal overflow, got {}", fmt_ingest(&other)),
    }
}

/// (#1183) `MAX_OPEN_BLOCKS` only caps concurrent blocks: sequential
/// signature-only thinking blocks are each finalized on stop, so their
/// retained signature bytes must still hit the 16 MiB per-turn bound.
#[tokio::test]
async fn sequential_signature_only_blocks_exceed_turn_byte_cap() {
    let signature = "x".repeat(MAX_SIGNATURE_CHARS);
    let mut frames = vec![sse(
        r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
    )];
    // 1024 blocks land exactly on the cap; the next one crosses it.
    for i in 0..=MAX_TOTAL_STREAM_BYTES / MAX_SIGNATURE_CHARS {
        frames.push(sse(&format!(
            r#"{{"type":"content_block_start","index":{i},"content_block":{{"type":"thinking","signature":"{signature}"}}}}"#
        )));
        frames.push(sse(&format!(
            r#"{{"type":"content_block_stop","index":{i}}}"#
        )));
    }
    frames.push(sse(r#"{"type":"message_stop"}"#));
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(anthropic_stream(&frames), &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => assert_eq!(err.code, "stream_too_large"),
        other => panic!("expected Fatal overflow, got {}", fmt_ingest(&other)),
    }
}

/// (#1183) A chunk send blocked on a stalled consumer (channel never
/// polled) must still observe abort and return promptly.
#[tokio::test]
async fn stalled_consumer_abort_during_blocked_chunk_send_returns_aborted() {
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"first"}}"#,
        ),
        sse(
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"second"}}"#,
        ),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(r#"{"type":"message_stop"}"#),
    ];
    // Capacity 1: "first" fills it; the consumer never polls.
    let (tx, _rx) = mpsc::channel(1);
    let (abort_tx, abort_rx) = watch::channel(false);
    let mut config = make_test_config();
    config.abort_rx = abort_rx;
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let _ = abort_tx.send(true);
    });
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ingest_with(anthropic_stream(&frames), &config, &tx),
    )
    .await
    .expect("abort must unblock a chunk send stalled on a full channel");
    assert!(
        matches!(result, StreamIngest::Aborted),
        "expected Aborted, got {}",
        fmt_ingest(&result)
    );
}

/// (#1314) OpenAI framed block mixing valid deltas and an invalid JSON line
/// logs-and-continues instead of failing the turn.
#[tokio::test]
async fn openai_framed_mixed_valid_and_invalid_lines_continues_turn() {
    let mixed = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"first\"},\"finish_reason\":null,\"index\":0}],\"id\":\"m\",\"model\":\"m\",\"object\":\"chat.completion.chunk\"}\n",
        "data: {not valid json}\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\" second\"},\"finish_reason\":null,\"index\":0}],\"id\":\"m\",\"model\":\"m\",\"object\":\"chat.completion.chunk\"}"
    );
    let stream = openai_stream(&[mixed, "data: [DONE]"]);
    let (tx, mut rx) = mpsc::channel(16);
    let config = make_test_config();
    let (result, warns) = capture_warns(ingest_with(stream, &config, &tx)).await;
    assert!(
        matches!(result, StreamIngest::Continue(_)),
        "expected Continue, got {}",
        fmt_ingest(&result)
    );
    let mut text = String::new();
    while let Ok(ev) = rx.try_recv() {
        if let EngineEvent::AssistantChunk { content, .. } = ev {
            text.push_str(&content);
        }
    }
    assert_eq!(text, "first second");
    let skip_warns: Vec<_> = warns
        .iter()
        .filter(|w| w.contains("Skipping unparseable SSE event line"))
        .collect();
    assert_eq!(
        skip_warns.len(),
        1,
        "expected one payload-free WARN, got {warns:?}"
    );
    assert!(
        !skip_warns[0].contains("not valid json"),
        "parse warning leaked the offending payload: {}",
        skip_warns[0]
    );
}

/// (#1314) Anthropic framed block mixing valid deltas and an invalid JSON line
/// logs-and-continues instead of failing the turn.
#[tokio::test]
async fn anthropic_framed_mixed_valid_and_invalid_lines_continues_turn() {
    let mixed = concat!(
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"alpha\"}}\n",
        "data: {not valid json}\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" beta\"}}\n\n"
    );
    let frames = [
        sse(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":0}}}"#,
        ),
        sse(r#"{"type":"content_block_start","index":0,"content_block":{"type":"text"}}"#),
        mixed.to_string(),
        sse(r#"{"type":"content_block_stop","index":0}"#),
        sse(r#"{"type":"message_stop"}"#),
    ];
    let (tx, mut rx) = mpsc::channel(16);
    let config = make_test_config();
    let (result, warns) = capture_warns(ingest_with(anthropic_stream(&frames), &config, &tx)).await;
    assert!(
        matches!(result, StreamIngest::Continue(_)),
        "expected Continue, got {}",
        fmt_ingest(&result)
    );
    let mut text = String::new();
    while let Ok(ev) = rx.try_recv() {
        if let EngineEvent::AssistantChunk { content, .. } = ev {
            text.push_str(&content);
        }
    }
    assert_eq!(text, "alpha beta");
    let skip_warns: Vec<_> = warns
        .iter()
        .filter(|w| w.contains("Skipping unparseable SSE event line"))
        .collect();
    assert_eq!(
        skip_warns.len(),
        1,
        "expected one payload-free WARN, got {warns:?}"
    );
    assert!(
        !skip_warns[0].contains("not valid json"),
        "parse warning leaked the offending payload: {}",
        skip_warns[0]
    );
}

/// (#1314) Oversized OpenAI SSE frame buffer stays fatal.
#[tokio::test]
async fn openai_sse_frame_overflow_is_fatal() {
    let huge = vec![b'x'; crate::api::sse_framing::MAX_SSE_FRAME_BYTES + 1];
    let stream = UnifiedStream::OpenAi(OpenAiSseStream::new(futures::stream::iter(vec![Ok(
        Bytes::from(huge),
    )])));
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(stream, &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => {
            assert_eq!(err.code, "stream_error");
            assert!(
                err.message.contains("SSE frame overflow"),
                "unexpected message: {}",
                err.message
            );
        }
        other => panic!("expected Fatal overflow, got {}", fmt_ingest(&other)),
    }
}

/// (#1314) Oversized Anthropic SSE frame buffer stays fatal.
#[tokio::test]
async fn anthropic_sse_frame_overflow_is_fatal() {
    let huge = vec![b'x'; crate::api::sse_framing::MAX_SSE_FRAME_BYTES + 1];
    let stream = UnifiedStream::Anthropic(crate::api::anthropic_client::SseStream::new(
        futures::stream::iter(vec![Ok(Bytes::from(huge))]),
    ));
    let (tx, _rx) = mpsc::channel(16);
    let config = make_test_config();
    let result = ingest_with(stream, &config, &tx).await;
    match result {
        StreamIngest::Fatal(err) => {
            assert_eq!(err.code, "stream_error");
            assert!(
                err.message.contains("SSE frame overflow"),
                "unexpected message: {}",
                err.message
            );
        }
        other => panic!("expected Fatal overflow, got {}", fmt_ingest(&other)),
    }
}

fn fmt_ingest(result: &StreamIngest) -> String {
    match result {
        StreamIngest::Continue(_) => "Continue".to_string(),
        StreamIngest::Aborted => "Aborted".to_string(),
        StreamIngest::Fatal(err) => format!("Fatal({})", err.code),
        StreamIngest::RetryableError(err) => format!("RetryableError({})", err.code),
        StreamIngest::Timeout { .. } => "Timeout".to_string(),
    }
}
