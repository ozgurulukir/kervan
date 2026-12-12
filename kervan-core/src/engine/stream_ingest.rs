use futures::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::api::protocol::{ApiError, ApiStreamEvent};
use crate::api::unified::UnifiedStream;
use crate::engine::cost_tracker::CostTracker;
use crate::engine::query_engine::{
    EngineError, EngineEvent, QueryLoopConfig, QueryResult, QueryStatus,
};
use crate::engine::tool_loop::accumulate_usage;
use crate::models::message::{ContentBlock, Message, MessageContent, Usage};

/// Content accumulated from one assistant turn's SSE stream.
pub struct IngestedTurn {
    pub content_blocks: Vec<ContentBlock>,
    pub stop_reason: Option<String>,
}

/// Outcome of consuming one SSE stream. `Continue` yields the ingested
/// assistant turn; the other variants have already sent their terminal event
/// (`Result{Aborted}` or `Error`) and the loop must stop — the payload is
/// carried back so the loop can record a trajectory for the query.
pub enum StreamIngest {
    Continue(IngestedTurn),
    /// Mid-stream abort: a `Result{Aborted}` event was already sent.
    Aborted,
    /// Fatal failure: an Error event was already sent to `tx`.
    Fatal(EngineError),
    /// The stream ended before its terminal `MessageStop`/`[DONE]` event.
    /// Accumulated content is incomplete; the caller must retry the API call.
    RetryableError(EngineError),
}

/// True for provider-declared transient stream errors: rate limiting and
/// server-side failures, whether carried as the dedicated variants or as
/// a 5xx `HttpError` (the shape mid-stream provider errors arrive in).
/// Auth, bad-request, parse and network errors stay fatal.
fn is_retryable_stream_error(error: &ApiError) -> bool {
    matches!(
        error,
        ApiError::RateLimited
            | ApiError::ServerError { .. }
            | ApiError::HttpError {
                status: 500..=599,
                ..
            }
    )
}

/// The retryable form of a stream error: nothing streamed yet, so the
/// caller may replay the turn; `partial_output: false` is what the
/// loop's truncated-stream streak reads to allow the retry (#560).
fn retryable_stream_error(error: &ApiError) -> EngineError {
    EngineError {
        code: "stream_error".to_string(),
        message: format!("{error}"),
        details: Some(serde_json::json!({ "partial_output": false })),
    }
}

/// Send the terminal `Result` event that ends a query.
#[allow(clippy::too_many_arguments)]
pub async fn send_terminal_result(
    tx: &mpsc::Sender<EngineEvent>,
    start_time: std::time::Instant,
    cost_tracker: &CostTracker,
    usage: Usage,
    num_turns: u32,
    status: QueryStatus,
    error: Option<EngineError>,
    text: Option<String>,
    stop_reason: Option<String>,
) {
    let _ = tx
        .send(EngineEvent::Result(QueryResult {
            status,
            error,
            text,
            stop_reason,
            total_cost_usd: cost_tracker.total_cost(),
            usage,
            num_turns,
            duration_ms: start_time.elapsed().as_millis() as u64,
        }))
        .await;
}

/// Outcome of parsing a completed tool_use block's buffered input JSON.
#[derive(Debug)]
pub enum ToolInputJson {
    /// The buffer holds no arguments at all (empty or whitespace).
    Empty,
    /// The buffer parsed successfully.
    Parsed(Value),
    /// A non-empty buffer that failed to parse, with the parse error.
    Malformed(String),
}

/// Classify the accumulated `input_json_delta` buffer of a tool_use block.
///
/// Some APIs send the full input in `content_block_start` while others stream
/// `input_json_delta` chunks; if a provider sends both, the concatenated
/// buffer is invalid JSON and must surface as `Malformed` — never silently
/// degrade to an empty object.
pub fn parse_tool_input_json(buffer: &str) -> ToolInputJson {
    if buffer.trim().is_empty() {
        return ToolInputJson::Empty;
    }
    match serde_json::from_str(buffer) {
        Ok(value) => ToolInputJson::Parsed(value),
        Err(err) => ToolInputJson::Malformed(err.to_string()),
    }
}

/// Bounded snippet of a malformed input buffer for error logs.
fn tool_input_snippet(buffer: &str) -> String {
    const MAX_SNIPPET_CHARS: usize = 200;
    let mut snippet: String = buffer.trim().chars().take(MAX_SNIPPET_CHARS).collect();
    if buffer.trim().chars().count() > MAX_SNIPPET_CHARS {
        snippet.push('…');
    }
    snippet
}

/// Apply one `message_delta` usage sample (#640): its output_tokens is
/// cumulative for the current message, so only the portion past
/// `*message_output_counted` is recorded; input-side fields are added as
/// reported. Cost accumulates from the same effective numbers.
fn record_delta_usage(
    total_usage: &mut Usage,
    usage: &Value,
    message_output_counted: &mut u64,
    cost_tracker: &mut CostTracker,
    model: &str,
) {
    let cumulative_output = usage
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let incremental_output = cumulative_output.saturating_sub(*message_output_counted);
    *message_output_counted = (*message_output_counted).max(cumulative_output);
    let mut effective = usage.clone();
    if let Some(obj) = effective.as_object_mut() {
        obj.insert(
            "output_tokens".to_string(),
            serde_json::json!(incremental_output),
        );
    }
    accumulate_usage(total_usage, &effective);
    cost_tracker.accumulate(
        &Usage {
            input_tokens: effective
                .get("input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            output_tokens: incremental_output,
            cache_creation_input_tokens: effective
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64()),
            cache_read_input_tokens: effective
                .get("cache_read_input_tokens")
                .and_then(|v| v.as_u64()),
        },
        model,
    );
}

/// Apply the `message_start` usage seed (#640): input-side counts are
/// authoritative for the message; the tiny output seed is superseded by the
/// final cumulative delta, so it is recorded as zero instead of stacking on
/// top of the real total. Returns the reported input tokens for
/// token-counter calibration, or `None` when the message carries no usage.
fn record_start_usage(
    total_usage: &mut Usage,
    message: &Value,
    cost_tracker: &mut CostTracker,
    model: &str,
) -> Option<u64> {
    let usage_val = message.get("usage")?;
    let mut seed = usage_val.clone();
    if let Some(obj) = seed.as_object_mut() {
        obj.insert("output_tokens".to_string(), serde_json::json!(0));
    }
    accumulate_usage(total_usage, &seed);
    let input = seed
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    cost_tracker.accumulate(
        &Usage {
            input_tokens: input,
            output_tokens: 0,
            cache_creation_input_tokens: seed
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64()),
            cache_read_input_tokens: seed.get("cache_read_input_tokens").and_then(|v| v.as_u64()),
        },
        model,
    );
    Some(input)
}

/// Ingest the SSE stream for one assistant turn, accumulating content blocks,
/// usage, and cost. On `Aborted`/`Fatal` the terminal event (`Result{Aborted}`
/// or `Error`) has already been sent to `tx`; the payload lets the caller
/// record a trajectory before returning.
#[allow(clippy::too_many_arguments)]
pub async fn ingest_stream_events(
    mut stream: UnifiedStream,
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
    total_usage: &mut Usage,
    cost_tracker: &mut CostTracker,
    turn_count: u32,
    start_time: std::time::Instant,
) -> StreamIngest {
    // Process SSE stream events, accumulating content blocks
    let mut assistant_content_blocks: Vec<ContentBlock> = Vec::new();
    let mut current_text = String::new();
    let mut current_tool_id = String::new();
    let mut current_tool_name = String::new();
    let mut current_tool_input_json = String::new();
    let mut current_thinking_text = String::new();
    // Provider-native reasoning detail entries accumulated from
    // thinking deltas (#1055 passthrough; empty on Anthropic path).
    let mut current_reasoning_details: Vec<Value> = Vec::new();
    let mut stop_reason: Option<String> = None;
    // Whether the provider's terminal event was observed. EOF without it means
    // the answer is truncated and must be retried, not reported as complete
    // (issue #560).
    let mut terminal_seen = false;
    // Whether any visible assistant content was already streamed to the
    // client. A retry after that would append a second answer to the
    // partial one the user is already reading (#560).
    let mut emitted_output = false;
    // Track what kind of block we're in: "text", "tool_use", "thinking", or ""
    let mut current_block_type = String::new();
    // Cumulative output tokens already counted for the current assistant
    // message (#640): `message_delta` usage is cumulative for the message
    // while `message_start` carries only a small seed, so counting both
    // inflates every turn. The counter resets at each `message_start`.
    let mut message_output_counted: u64 = 0;

    while let Some(event_result) = tokio::select! {
        result = stream.next() => result,
        // Event-driven abort: resolves immediately when abort fires,
        // vs the old 500ms polling loop.
        _ = crate::engine::wait_for_abort(config.abort_rx.clone()) => {
            crate::log_lifecycle!(info, "Query aborted during stream processing");
            let fixed = crate::engine::cleanup_orphan_tool_uses(messages);
            if fixed > 0 {
                crate::log_lifecycle!(
                    info,
                    "Cleaned up {} orphan tool_use block(s) after stream abort",
                    fixed
                );
            }
            send_terminal_result(
                tx,
                start_time,
                cost_tracker,
                total_usage.clone(),
                turn_count,
                QueryStatus::Aborted,
                None,
                None,
                None,
            )
            .await;
            return StreamIngest::Aborted;
        }
    } {
        match event_result {
            Ok(event) => match event {
                ApiStreamEvent::ContentBlockStart { content_block, .. } => {
                    let block_type = content_block
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    current_block_type = block_type.to_string();
                    match block_type {
                        "text" => {
                            current_text = String::new();
                        }
                        "tool_use" => {
                            current_tool_id = content_block
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            current_tool_name = content_block
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            // Some APIs send the full input in content_block_start
                            // instead of streaming via input_json_delta. Pre-seed
                            // current_tool_input_json if a non-empty input is present.
                            current_tool_input_json = match content_block.get("input") {
                                Some(v)
                                    if v.is_object()
                                        && v.as_object().is_some_and(|o| !o.is_empty()) =>
                                {
                                    serde_json::to_string(v).unwrap_or_default()
                                }
                                _ => String::new(),
                            };
                        }
                        "thinking" => {
                            current_thinking_text = String::new();
                            current_reasoning_details.clear();
                        }
                        _ => {}
                    }
                }
                ApiStreamEvent::ContentBlockDelta { delta, .. } => {
                    let delta_type = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match delta_type {
                        "text_delta" => {
                            if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                                current_text.push_str(text);
                                emitted_output = true;
                                // Emit AssistantChunk
                                let _ = tx
                                    .send(EngineEvent::AssistantChunk {
                                        content: text.to_string(),
                                        tool_use_id: None,
                                    })
                                    .await;
                            }
                        }
                        "input_json_delta" => {
                            if let Some(partial) =
                                delta.get("partial_json").and_then(|v| v.as_str())
                            {
                                current_tool_input_json.push_str(partial);
                            }
                        }
                        "thinking_delta" => {
                            if let Some(text) = delta.get("thinking").and_then(|v| v.as_str()) {
                                current_thinking_text.push_str(text);
                                emitted_output = true;
                                // Emit ThinkingChunk to CLI
                                let _ = tx
                                    .send(EngineEvent::ThinkingChunk {
                                        content: text.to_string(),
                                    })
                                    .await;
                            }
                            // Provider-native detail entries ride the
                            // delta for verbatim replay (#1055); they
                            // accumulate onto the thinking block below.
                            if let Some(details) =
                                delta.get("reasoning_details").and_then(|d| d.as_array())
                            {
                                current_reasoning_details.extend(details.iter().cloned());
                            }
                        }
                        _ => {}
                    }
                }
                ApiStreamEvent::ContentBlockStop { .. } => {
                    match current_block_type.as_str() {
                        "text" => {
                            if !current_text.is_empty() {
                                assistant_content_blocks.push(ContentBlock::Text {
                                    text: current_text.clone(),
                                });
                            }
                        }
                        "tool_use" => {
                            match parse_tool_input_json(&current_tool_input_json) {
                                ToolInputJson::Empty => {
                                    crate::log_lifecycle!(
                                        warn,
                                        "[WARN] tool_use '{}' (id={}) has empty input_json — model returned no arguments",
                                        current_tool_name,
                                        current_tool_id
                                    );
                                    assistant_content_blocks.push(ContentBlock::ToolUse {
                                        id: current_tool_id.clone(),
                                        name: current_tool_name.clone(),
                                        input: Value::Object(serde_json::Map::new()),
                                    });
                                }
                                ToolInputJson::Parsed(input) => {
                                    assistant_content_blocks.push(ContentBlock::ToolUse {
                                        id: current_tool_id.clone(),
                                        name: current_tool_name.clone(),
                                        input,
                                    });
                                }
                                ToolInputJson::Malformed(err) => {
                                    // A non-empty but unparseable buffer must NOT degrade
                                    // to `{}`: tools would run with no arguments (no-op or
                                    // destructive defaults) while the model believes the
                                    // call succeeded. Drop the block and say so loudly.
                                    crate::log_lifecycle!(
                                        error,
                                        "[ERROR] tool_use '{}' (id={}) has malformed input_json ({}); dropping the tool call so it cannot run with empty arguments. Buffer: {}",
                                        current_tool_name,
                                        current_tool_id,
                                        err,
                                        tool_input_snippet(&current_tool_input_json)
                                    );
                                }
                            }
                        }
                        "thinking"
                            if !current_thinking_text.is_empty()
                                || !current_reasoning_details.is_empty() =>
                        {
                            // Encrypted-only reasoning (no readable text)
                            // still yields a block so its details survive
                            // for same-provider replay (#1055).
                            assistant_content_blocks.push(ContentBlock::Thinking {
                                thinking: current_thinking_text.clone(),
                                reasoning_details: if current_reasoning_details.is_empty() {
                                    None
                                } else {
                                    Some(Value::Array(current_reasoning_details.clone()))
                                },
                            });
                        }
                        _ => {}
                    }
                    current_block_type.clear();
                }
                ApiStreamEvent::MessageDelta { delta, usage, .. } => {
                    if let Some(sr) = delta.get("stop_reason").and_then(|v| v.as_str()) {
                        stop_reason = Some(sr.to_string());
                    }
                    record_delta_usage(
                        total_usage,
                        &usage,
                        &mut message_output_counted,
                        cost_tracker,
                        &config.model,
                    );
                }
                ApiStreamEvent::MessageStart { message } => {
                    // New message boundary: its delta cumulative counter
                    // starts from zero (#640).
                    message_output_counted = 0;
                    // Calibrate the token counter against the real API-reported input_tokens.
                    // This anchors future estimates to the truth, so subsequent
                    // tiktoken-based deltas only need to count newly-added messages.
                    if let Some(input) =
                        record_start_usage(total_usage, &message, cost_tracker, &config.model)
                    {
                        if input > 0 {
                            // Clone the calibrated counter so the mutex guard is
                            // dropped before the awaited disk write.
                            let counter_snapshot = {
                                let mut counter = config.token_counter.lock().await;
                                counter.calibrate(input, messages.len());
                                counter.clone()
                            };
                            if let Some(ref sid) = config.session_id {
                                counter_snapshot.save_baseline(sid).await;
                            }
                        }
                    }
                }
                ApiStreamEvent::MessageStop => {
                    terminal_seen = true;
                    break;
                }
                ApiStreamEvent::Error { error } => {
                    let err = EngineError {
                        code: error.error_type,
                        message: error.message,
                        details: None,
                    };
                    let _ = tx.send(EngineEvent::Error(err.clone())).await;
                    return StreamIngest::Fatal(err);
                }
                ApiStreamEvent::Ping => {}
            },
            Err(e) => {
                // A provider-declared transient error (5xx / 429) before
                // anything reached the client is retryable, exactly like
                // a bare-EOF truncation (#560): the caller replays the
                // same messages, so the user message must stay put and
                // no Error event is sent yet — the retryable arm reports
                // it if the retry budget runs out. Once output has been
                // streamed, retrying would duplicate it, so the error
                // stays fatal and honest.
                if !emitted_output && is_retryable_stream_error(&e) {
                    return StreamIngest::RetryableError(retryable_stream_error(&e));
                }
                // Stream error — clean up: if no assistant content was accumulated,
                // remove the user message to keep history valid
                if assistant_content_blocks.is_empty() {
                    if let Some(last) = messages.last() {
                        if matches!(&last.content, MessageContent::User { .. }) {
                            messages.pop();
                        }
                    }
                }
                let err = EngineError {
                    code: "stream_error".to_string(),
                    message: format!("{}", e),
                    details: None,
                };
                let _ = tx.send(EngineEvent::Error(err.clone())).await;
                return StreamIngest::Fatal(err);
            }
        }
    }

    if !terminal_seen {
        return StreamIngest::RetryableError(EngineError {
            code: "stream_truncated".to_string(),
            message:
                "Stream ended before the terminal MessageStop event; the response is incomplete"
                    .to_string(),
            details: Some(serde_json::json!({ "partial_output": emitted_output })),
        });
    }

    StreamIngest::Continue(IngestedTurn {
        content_blocks: assistant_content_blocks,
        stop_reason,
    })
}

#[cfg(test)]
mod tests {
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
                max_retries: None,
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

        let result = ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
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

        let result = ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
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

        let result = ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
        )
        .await;

        match result {
            StreamIngest::Fatal(err) => {
                assert!(err.message.contains("upstream exploded"), "{}", err.message);
            }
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

        let result = ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
        )
        .await;

        match result {
            StreamIngest::Continue(turn) => assert_eq!(turn.content_blocks.len(), 1),
            StreamIngest::RetryableError(_) => panic!("real [DONE] reported as truncated"),
            StreamIngest::Aborted => panic!("real [DONE] reported as Aborted"),
            StreamIngest::Fatal(_) => panic!("real [DONE] reported as Fatal"),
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

        let result = ingest_stream_events(
            stream,
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
        )
        .await;

        match result {
            StreamIngest::Continue(turn) => {
                assert_eq!(turn.content_blocks.len(), 1);
                match &turn.content_blocks[0] {
                    ContentBlock::Thinking {
                        thinking,
                        reasoning_details,
                    } => {
                        assert_eq!(thinking, "step by step");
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

        let result = ingest_stream_events(
            anthropic_stream(&frames),
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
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

        let result = ingest_stream_events(
            anthropic_stream(&frames),
            &mut messages,
            &tx,
            &config,
            &mut usage,
            &mut cost,
            1,
            std::time::Instant::now(),
        )
        .await;
        assert!(matches!(result, StreamIngest::Continue(_)));

        assert_eq!(usage.input_tokens, 50);
        assert_eq!(
            usage.output_tokens, 48,
            "the final cumulative delta wins; seed and earlier deltas are not stacked (#640)"
        );
    }
}
