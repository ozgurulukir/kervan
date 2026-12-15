use futures::StreamExt;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::api::protocol::{ApiError, ApiStreamEvent};
use crate::api::unified::UnifiedStream;
use crate::engine::cost_tracker::CostTracker;
use crate::engine::query_engine::{
    EngineError, EngineEvent, QueryLoopConfig, QueryResult, QueryStatus,
};
use crate::engine::stream_watchdog::{
    log_stream_timeout, log_watchdog, StreamTiming, StreamWatchdog,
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
    /// The whole-body safety ceiling fired while ingesting (#1167). Unlike
    /// `Aborted`/`Fatal`, no terminal event has been sent: the caller emits
    /// the `stream_timeout` error, records telemetry with `first_token_ms`
    /// when a token had already arrived, and removes the unanswered prompt.
    Timeout {
        first_token_ms: Option<u64>,
    },
}

/// One tick of the ingest `select!`: a stream item, abort, timeout ceiling, or
/// a watchdog check instant (#1167).
enum StreamStep {
    Event(Option<Result<ApiStreamEvent, ApiError>>),
    Abort,
    Timeout,
    Watchdog,
}

/// Effective hard ceiling for one streaming API call body: configured
/// `api_timeout_secs` or the daemon default when unset.
pub fn stream_timeout_secs(config: &QueryLoopConfig) -> u64 {
    if config.api_timeout_secs > 0 {
        config.api_timeout_secs
    } else {
        crate::engine::failover::API_CALL_TIMEOUT_SECS
    }
}

/// Handle a mid-stream operator abort: clean orphan tool uses, send the
/// terminal `Result{Aborted}`, and return the `Aborted` ingest outcome.
async fn abort_stream_ingest(
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    start_time: std::time::Instant,
    cost_tracker: &CostTracker,
    total_usage: &Usage,
    turn_count: u32,
) -> StreamIngest {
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
    StreamIngest::Aborted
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

/// Per-thinking-block cap on accumulated `reasoning_details` entries
/// (#1075). Entries are persisted verbatim in session transcripts and
/// now count toward token estimates, so ingest bounds them; overflow
/// is dropped loudly in the thinking-delta arm.
const MAX_REASONING_DETAIL_ENTRIES: usize = 64;

/// Per-thinking-block cap on the captured Anthropic `signature`
/// (#1055), mirroring the `reasoning_details` bound above: the
/// signature is persisted verbatim in session transcripts, so ingest
/// bounds it; overflow is truncated loudly by `cap_signature`, shared
/// by the `content_block_start` seed and the `signature_delta` arm.
/// Real Anthropic signatures are a few hundred base64 chars.
const MAX_SIGNATURE_CHARS: usize = 16_384;

/// Bound a captured signature to `MAX_SIGNATURE_CHARS`, truncating
/// loudly: the value is persisted verbatim in session transcripts, so
/// an unbounded provider stream cannot grow the block without limit.
/// `source` names the capture site in the warning.
fn cap_signature(sig: &str, source: &str) -> String {
    if sig.chars().count() > MAX_SIGNATURE_CHARS {
        crate::log_lifecycle!(
            warn,
            "[WARN] {} exceeds {} chars; truncating (#1055)",
            source,
            MAX_SIGNATURE_CHARS
        );
        sig.chars().take(MAX_SIGNATURE_CHARS).collect()
    } else {
        sig.to_string()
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

/// Accumulator for one content block that has started but not yet stopped.
/// Blocks live on a stack rather than in a single "current" slot:
/// OpenAI-compatible gateways interleave block types within a turn —
/// opencode-go, for example, emits an encrypted `reasoning_details`
/// delta after the tool-call block has started. A single current-type
/// slot loses whichever block was open when the interleaved block
/// starts (the thinking stop cleared the type, so the later tool stop
/// matched nothing and the tool call vanished).
enum OpenBlockKind {
    Text(String),
    Thinking {
        text: String,
        /// Provider-native detail entries (`reasoning_details`) riding
        /// thinking deltas, accumulated verbatim for replay (#1055).
        reasoning_details: Vec<Value>,
        /// Anthropic-native signature from `signature_delta`,
        /// captured verbatim for replay (#1055).
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input_json: String,
    },
    Unknown,
}

struct OpenBlock {
    index: u32,
    kind: OpenBlockKind,
}

fn open_block_kind_matches(kind: &OpenBlockKind, wanted: &str) -> bool {
    matches!(
        (kind, wanted),
        (OpenBlockKind::Text(_), "text")
            | (OpenBlockKind::Thinking { .. }, "thinking")
            | (OpenBlockKind::ToolUse { .. }, "tool_use")
    )
}

/// Position of the open block a delta belongs to: the most recent block
/// matching both index and kind, else the most recent block of that
/// kind. Index-first keeps parallel tool calls apart; the kind fallback
/// tolerates translators that reuse index 0 (the OpenAI adapter's
/// thinking block).
fn find_open_block(blocks: &[OpenBlock], index: u32, kind: &str) -> Option<usize> {
    blocks
        .iter()
        .rposition(|b| b.index == index && open_block_kind_matches(&b.kind, kind))
        .or_else(|| {
            blocks
                .iter()
                .rposition(|b| open_block_kind_matches(&b.kind, kind))
        })
}

/// Finalize one stopped block into the turn's content blocks, applying
/// the per-kind rules: empty text/thinking yield no block, and a
/// malformed tool-input buffer drops the call loudly instead of running
/// it with `{}` arguments.
fn finalize_open_block(block: OpenBlock, out: &mut Vec<ContentBlock>) {
    match block.kind {
        OpenBlockKind::Text(text) => {
            if !text.is_empty() {
                out.push(ContentBlock::Text { text });
            }
        }
        OpenBlockKind::ToolUse {
            id,
            name,
            input_json,
        } if id.is_empty() || name.is_empty() => {
            // A start-less `input_json_delta` fallback (or a start
            // missing its id/name) synthesizes an unexecutable block:
            // ingest never learns a name from deltas, and a legitimate
            // start always carries both. Drop it loudly here instead
            // of failing later at tool resolution (#1080).
            crate::log_lifecycle!(
                error,
                "[ERROR] dropping phantom tool_use block at ingest: id={id:?} name={name:?} (start-less or malformed start); buffer: {}",
                tool_input_snippet(&input_json)
            );
        }
        OpenBlockKind::ToolUse {
            id,
            name,
            input_json,
        } => match parse_tool_input_json(&input_json) {
            ToolInputJson::Empty => {
                crate::log_lifecycle!(
                    warn,
                    "[WARN] tool_use '{}' (id={}) has empty input_json — model returned no arguments",
                    name,
                    id
                );
                out.push(ContentBlock::ToolUse {
                    id,
                    name,
                    input: Value::Object(serde_json::Map::new()),
                });
            }
            ToolInputJson::Parsed(input) => {
                out.push(ContentBlock::ToolUse { id, name, input });
            }
            ToolInputJson::Malformed(err) => {
                // A non-empty but unparseable buffer must NOT degrade
                // to `{}`: tools would run with no arguments (no-op or
                // destructive defaults) while the model believes the
                // call succeeded. Drop the block and say so loudly.
                crate::log_lifecycle!(
                    error,
                    "[ERROR] tool_use '{}' (id={}) has malformed input_json ({}); dropping the tool call so it cannot run with empty arguments. Buffer: {}",
                    name,
                    id,
                    err,
                    tool_input_snippet(&input_json)
                );
            }
        },
        OpenBlockKind::Thinking {
            text,
            reasoning_details,
            signature,
        } => {
            if !text.is_empty() || !reasoning_details.is_empty() || signature.is_some() {
                // Encrypted-only reasoning (no readable text) still
                // yields a block so its details survive for
                // same-provider replay (#1055); a signature-only
                // block is preserved the same way.
                out.push(ContentBlock::Thinking {
                    thinking: text,
                    reasoning_details: if reasoning_details.is_empty() {
                        None
                    } else {
                        Some(Value::Array(reasoning_details))
                    },
                    signature,
                });
            }
        }
        OpenBlockKind::Unknown => {}
    }
}

/// Finalize blocks still open at `message_stop`, in start order. A
/// well-formed stream stops every block first; leftovers mean a gateway
/// omitted a `content_block_stop`, and dropping them would lose a
/// complete tool call exactly as in #1078.
fn finalize_leftover_blocks(open_blocks: &mut Vec<OpenBlock>, out: &mut Vec<ContentBlock>) {
    if open_blocks.is_empty() {
        return;
    }
    crate::log_lifecycle!(
        warn,
        "[WARN] message_stop arrived with {} block(s) still open; finalizing them in start order",
        open_blocks.len()
    );
    for block in open_blocks.drain(..) {
        finalize_open_block(block, out);
    }
}

/// Terminal handling for an SSE stream error: retryable while nothing has
/// been emitted, fatal after visible/accumulated output with the prompt
/// removed when no assistant content was accumulated (#560).
async fn handle_stream_error(
    e: ApiError,
    emitted_output: bool,
    has_content: bool,
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
) -> StreamIngest {
    if !emitted_output && is_retryable_stream_error(&e) {
        return StreamIngest::RetryableError(retryable_stream_error(&e));
    }
    if !has_content {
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
    StreamIngest::Fatal(err)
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
    timing: &mut StreamTiming,
) -> StreamIngest {
    // Process SSE stream events, accumulating content blocks
    let mut assistant_content_blocks: Vec<ContentBlock> = Vec::new();
    // Blocks started but not yet stopped, in start order. A stack (not a
    // single current slot) so interleaved block types — a
    // `reasoning_details` delta arriving while a tool-call block is
    // open — cannot evict the block underneath them.
    let mut open_blocks: Vec<OpenBlock> = Vec::new();
    let mut stop_reason: Option<String> = None;
    // Whether the provider's terminal event was observed. EOF without it means
    // the answer is truncated and must be retried, not reported as complete
    // (issue #560).
    let mut terminal_seen = false;
    // Whether any visible assistant content was already streamed to the
    // client. A retry after that would append a second answer to the
    // partial one the user is already reading (#560).
    let mut emitted_output = false;
    // Cumulative output tokens already counted for the current assistant
    // message (#640): `message_delta` usage is cumulative for the message
    // while `message_start` carries only a small seed, so counting both
    // inflates every turn. The counter resets at each `message_start`.
    let mut message_output_counted: u64 = 0;

    let timeout_dur = std::time::Duration::from_secs(stream_timeout_secs(config));
    let timeout_deadline = tokio::time::Instant::now() + timeout_dur;
    let mut watchdog = StreamWatchdog::new(timeout_dur, std::time::Instant::now());
    loop {
        let watchdog_deadline = watchdog
            .next_deadline(timing)
            .map(tokio::time::Instant::from);
        let step = tokio::select! {
            result = stream.next() => StreamStep::Event(result),
            // Event-driven abort: resolves immediately when abort fires,
            // vs the old 500ms polling loop.
            _ = crate::engine::wait_for_abort(config.abort_rx.clone()) => StreamStep::Abort,
            _ = tokio::time::sleep_until(timeout_deadline) => StreamStep::Timeout,
            _ = async {
                match watchdog_deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => StreamStep::Watchdog,
        };
        let event_result = match step {
            StreamStep::Abort => {
                return abort_stream_ingest(
                    messages,
                    tx,
                    start_time,
                    cost_tracker,
                    total_usage,
                    turn_count,
                )
                .await;
            }
            StreamStep::Timeout => {
                let now = std::time::Instant::now();
                log_stream_timeout(timeout_dur, timing, Some(watchdog.idle_for(now)));
                return StreamIngest::Timeout {
                    first_token_ms: timing.first_token_ms,
                };
            }
            StreamStep::Watchdog => {
                let now = std::time::Instant::now();
                if let Some(phase) = watchdog.check(now, timing) {
                    log_watchdog(phase, timeout_dur, timing, Some(watchdog.idle_for(now)));
                }
                continue;
            }
            StreamStep::Event(None) => break,
            StreamStep::Event(Some(result)) => result,
        };
        match event_result {
            Ok(event) => {
                timing.record_event(&event);
                watchdog.observe_event(std::time::Instant::now());
                match event {
                    ApiStreamEvent::ContentBlockStart {
                        index,
                        content_block,
                    } => {
                        let block_type = content_block
                            .get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let kind = match block_type {
                            "text" => OpenBlockKind::Text(String::new()),
                            "tool_use" => {
                                // Some APIs send the full input in content_block_start
                                // instead of streaming via input_json_delta. Pre-seed
                                // the input buffer if a non-empty input is present.
                                let input_json = match content_block.get("input") {
                                    Some(v)
                                        if v.is_object()
                                            && v.as_object().is_some_and(|o| !o.is_empty()) =>
                                    {
                                        serde_json::to_string(v).unwrap_or_default()
                                    }
                                    _ => String::new(),
                                };
                                OpenBlockKind::ToolUse {
                                    id: content_block
                                        .get("id")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    name: content_block
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                    input_json,
                                }
                            }
                            "thinking" => OpenBlockKind::Thinking {
                                text: String::new(),
                                reasoning_details: Vec::new(),
                                // A start block may carry a signature
                                // (non-streaming-shaped gateways); the
                                // streaming shape leaves it empty here
                                // and fills it via `signature_delta`.
                                signature: content_block
                                    .get("signature")
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !s.is_empty())
                                    .map(|s| cap_signature(s, "content_block_start signature")),
                            },
                            _ => OpenBlockKind::Unknown,
                        };
                        open_blocks.push(OpenBlock { index, kind });
                    }
                    ApiStreamEvent::ContentBlockDelta { index, delta } => {
                        let delta_type = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        match delta_type {
                            "text_delta" => {
                                if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                                    let pos = find_open_block(&open_blocks, index, "text")
                                        .unwrap_or_else(|| {
                                            open_blocks.push(OpenBlock {
                                                index,
                                                kind: OpenBlockKind::Text(String::new()),
                                            });
                                            open_blocks.len() - 1
                                        });
                                    if let OpenBlockKind::Text(acc) = &mut open_blocks[pos].kind {
                                        acc.push_str(text);
                                    }
                                    // An empty text delta is not emitted
                                    // output (#1080): marking it would
                                    // report partial_output=true on a
                                    // truncated stream the user never saw
                                    // and block the #560 retry — the same
                                    // asymmetry the thinking arm below
                                    // already guards.
                                    if !text.is_empty() {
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
                            }
                            "input_json_delta" => {
                                if let Some(partial) =
                                    delta.get("partial_json").and_then(|v| v.as_str())
                                {
                                    let pos = find_open_block(&open_blocks, index, "tool_use")
                                        .unwrap_or_else(|| {
                                            open_blocks.push(OpenBlock {
                                                index,
                                                kind: OpenBlockKind::ToolUse {
                                                    id: String::new(),
                                                    name: String::new(),
                                                    input_json: String::new(),
                                                },
                                            });
                                            open_blocks.len() - 1
                                        });
                                    if let OpenBlockKind::ToolUse { input_json, .. } =
                                        &mut open_blocks[pos].kind
                                    {
                                        input_json.push_str(partial);
                                    }
                                }
                            }
                            "thinking_delta" => {
                                let text = delta.get("thinking").and_then(|v| v.as_str());
                                let pos = find_open_block(&open_blocks, index, "thinking")
                                    .unwrap_or_else(|| {
                                        open_blocks.push(OpenBlock {
                                            index,
                                            kind: OpenBlockKind::Thinking {
                                                text: String::new(),
                                                reasoning_details: Vec::new(),
                                                signature: None,
                                            },
                                        });
                                        open_blocks.len() - 1
                                    });
                                if let OpenBlockKind::Thinking {
                                    text: acc,
                                    reasoning_details,
                                    signature: _,
                                } = &mut open_blocks[pos].kind
                                {
                                    if let Some(t) = text {
                                        acc.push_str(t);
                                    }
                                    // Provider-native detail entries ride the
                                    // delta for verbatim replay (#1055); they
                                    // accumulate onto the thinking block, capped
                                    // per block (#1075) so a provider streaming
                                    // unbounded entries cannot grow the
                                    // persisted block without limit. Truncation
                                    // is loud, never silent.
                                    if let Some(details) =
                                        delta.get("reasoning_details").and_then(|d| d.as_array())
                                    {
                                        for entry in details {
                                            if reasoning_details.len()
                                                >= MAX_REASONING_DETAIL_ENTRIES
                                            {
                                                crate::log_lifecycle!(
                                                warn,
                                                "[WARN] reasoning_details truncated at {} entries for one thinking block; dropping further entries (#1075)",
                                                MAX_REASONING_DETAIL_ENTRIES
                                            );
                                                break;
                                            }
                                            reasoning_details.push(entry.clone());
                                        }
                                    }
                                }
                                // An encrypted-only detail carries no readable
                                // text: emitting an empty ThinkingChunk renders
                                // as "Thinking... (0 tok)" on the web surface,
                                // and marking output emitted would block the
                                // truncated-stream retry (#560) for a turn the
                                // user never saw. Only readable thinking counts.
                                if let Some(t) = text {
                                    if !t.is_empty() {
                                        emitted_output = true;
                                        // Emit ThinkingChunk to CLI
                                        let _ = tx
                                            .send(EngineEvent::ThinkingChunk {
                                                content: t.to_string(),
                                            })
                                            .await;
                                    }
                                }
                            }
                            // Anthropic `signature_delta` carries the
                            // thinking-block signature in the delta's
                            // `signature` field. Anthropic sends exactly
                            // one per thinking block, just before
                            // `content_block_stop`, holding the full
                            // signature (streaming docs; the SDK snapshot
                            // SETS the field) — so capture is a set, not
                            // an append, and a repeat delta replaces.
                            // The value rides the thinking block for
                            // verbatim Anthropic replay (#1055); the
                            // OpenAI adapter never reads it.
                            "signature_delta" => {
                                if let Some(sig) = delta.get("signature").and_then(|v| v.as_str()) {
                                    if !sig.is_empty() {
                                        let pos = find_open_block(&open_blocks, index, "thinking")
                                            .unwrap_or_else(|| {
                                                open_blocks.push(OpenBlock {
                                                    index,
                                                    kind: OpenBlockKind::Thinking {
                                                        text: String::new(),
                                                        reasoning_details: Vec::new(),
                                                        signature: None,
                                                    },
                                                });
                                                open_blocks.len() - 1
                                            });
                                        if let OpenBlockKind::Thinking { signature, .. } =
                                            &mut open_blocks[pos].kind
                                        {
                                            // Bound via the shared cap
                                            // helper (see `cap_signature`).
                                            *signature =
                                                Some(cap_signature(sig, "signature_delta"));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    ApiStreamEvent::ContentBlockStop { index } => {
                        // Finalize the most recently opened block with this
                        // index. Top-most wins because translators may reuse
                        // index 0 for successive blocks (the OpenAI adapter's
                        // thinking block); a stop with no matching open block
                        // is a duplicate and is ignored.
                        if let Some(pos) = open_blocks.iter().rposition(|b| b.index == index) {
                            let block = open_blocks.remove(pos);
                            finalize_open_block(block, &mut assistant_content_blocks);
                        }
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
                        finalize_leftover_blocks(&mut open_blocks, &mut assistant_content_blocks);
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
                }
            }
            Err(e) => {
                return handle_stream_error(
                    e,
                    emitted_output,
                    !assistant_content_blocks.is_empty(),
                    messages,
                    tx,
                )
                .await;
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
#[path = "stream_ingest_tests.rs"]
mod tests;
