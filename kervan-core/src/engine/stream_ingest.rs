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
use crate::models::message::{ContentBlock, Message, MessageContent, Usage};

mod usage;

use usage::{record_delta_usage, record_start_usage};

/// Content accumulated from one assistant turn's SSE stream.
pub struct IngestedTurn {
    pub content_blocks: Vec<ContentBlock>,
    pub stop_reason: Option<String>,
}

/// Outcome of one SSE stream: `Continue` yields the turn; other variants
/// already sent their terminal event and the loop must stop.
pub enum StreamIngest {
    Continue(IngestedTurn),
    Aborted,
    Fatal(EngineError),
    /// Stream ended before `MessageStop`/`[DONE]`; caller retries the call.
    RetryableError(EngineError),
    /// Body ceiling fired (#1167); no terminal event sent — caller emits
    /// `stream_timeout`, records TTFT when a token arrived, drops the prompt.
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

/// Mid-stream abort: clean orphans and return `Aborted`. The caller owns
/// the terminal `Result{Aborted}` event (`send_terminal_result`, awaited
/// like the loop-top abort): a best-effort `try_send` here could silently
/// drop it on a full channel, leaving the consumer awaiting `Result`
/// forever (#1183 review).
fn abort_stream_ingest(messages: &mut Vec<Message>) -> StreamIngest {
    crate::log_lifecycle!(info, "Query aborted during stream processing");
    let fixed = crate::engine::cleanup_orphan_tool_uses(messages);
    if fixed > 0 {
        crate::log_lifecycle!(
            info,
            "Cleaned up {} orphan tool_use block(s) after stream abort",
            fixed
        );
    }
    StreamIngest::Aborted
}

/// True for provider-declared transient stream errors: rate limiting and
/// server-side failures, whether carried as the dedicated variants or as
/// a 5xx `HttpError` (the shape mid-stream provider errors arrive in).
/// Auth, bad-request, SSE frame overflow and network errors stay fatal
/// (per-line `ParseError` is logged and skipped in `ingest_stream_events`).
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

/// Classify a tool_use `input_json_delta` buffer. A provider sending both
/// start input and deltas concatenates into invalid JSON: `Malformed`,
/// never a silent `{}`.
pub fn parse_tool_input_json(buffer: &str) -> ToolInputJson {
    if buffer.trim().is_empty() {
        return ToolInputJson::Empty;
    }
    match serde_json::from_str(buffer) {
        Ok(value) => ToolInputJson::Parsed(value),
        Err(err) => ToolInputJson::Malformed(err.to_string()),
    }
}

/// Per-thinking-block caps (#1075/#1055): entries/signature persist
/// verbatim, so ingest bounds them; overflow drops/truncates loudly.
const MAX_REASONING_DETAIL_ENTRIES: usize = 64;
const MAX_SIGNATURE_CHARS: usize = 16_384;

/// Ingest bounds (#1183): 1 MiB per text/thinking/tool-input block (a full
/// 200k-token context is ~0.8 MiB of text) and 16 MiB per turn. Overflow is
/// a fatal ingest error, never silent truncation (truncated tool JSON
/// would corrupt the call).
const MAX_TEXT_BLOCK_BYTES: usize = 1 << 20;
const MAX_THINKING_BLOCK_BYTES: usize = 1 << 20;
const MAX_TOOL_INPUT_BYTES: usize = 1 << 20;
const MAX_OPEN_BLOCKS: usize = 64;
const MAX_TOTAL_STREAM_BYTES: usize = 16 << 20;

/// Bound a captured signature to `MAX_SIGNATURE_CHARS`, truncating loudly.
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

/// Append iff per-block and turn-total caps hold (#1183); false = overflow.
fn append_capped(acc: &mut String, chunk: &str, cap: usize, total: &mut usize) -> bool {
    if acc.len() + chunk.len() > cap || total.saturating_add(chunk.len()) > MAX_TOTAL_STREAM_BYTES {
        return false;
    }
    acc.push_str(chunk);
    *total += chunk.len();
    true
}

fn append_text(acc: &mut String, chunk: &str, total: &mut usize) -> bool {
    append_capped(acc, chunk, MAX_TEXT_BLOCK_BYTES, total)
}

fn append_thinking(acc: &mut String, chunk: &str, total: &mut usize) -> bool {
    append_capped(acc, chunk, MAX_THINKING_BLOCK_BYTES, total)
}

fn append_tool(acc: &mut String, chunk: &str, total: &mut usize) -> bool {
    append_capped(acc, chunk, MAX_TOOL_INPUT_BYTES, total)
}

/// Fatal ingest error (#1183): best-effort Error event via `try_send` (a
/// stalled consumer cannot wedge the terminal path), then `Fatal`.
fn fatal_ingest_error(tx: &mpsc::Sender<EngineEvent>, code: &str, message: String) -> StreamIngest {
    let err = EngineError {
        code: code.to_string(),
        message,
        details: None,
    };
    if tx.try_send(EngineEvent::Error(err.clone())).is_err() {
        crate::log_lifecycle!(warn, "[WARN] ingest error event undeliverable ({code})");
    }
    StreamIngest::Fatal(err)
}

/// Fatal overflow error (#1183) naming the block kind that exceeded its cap.
fn overflow_fatal(tx: &mpsc::Sender<EngineEvent>, what: &str) -> StreamIngest {
    fatal_ingest_error(
        tx,
        "stream_too_large",
        format!("{what} exceeds ingest cap (#1183)"),
    )
}

/// Why a chunk send stopped (#1183): abort/timeout raced the send.
enum ChunkSend {
    Aborted,
    Timeout,
}

/// Send a chunk racing abort/timeout; `Err` carries the stopping outcome.
async fn send_ingest_chunk(
    tx: &mpsc::Sender<EngineEvent>,
    event: EngineEvent,
    config: &QueryLoopConfig,
    deadline: tokio::time::Instant,
) -> Result<(), ChunkSend> {
    tokio::select! {
        biased;
        _ = crate::engine::wait_for_abort(config.abort_rx.clone()) => Err(ChunkSend::Aborted),
        _ = tokio::time::sleep_until(deadline) => Err(ChunkSend::Timeout),
        _ = tx.send(event) => Ok(()),
    }
}

/// Accumulator for a started-but-unstopped block. Blocks form a stack:
/// gateways interleave types within a turn (e.g. `reasoning_details`
/// after a tool block started), and a single current slot lost the
/// block underneath (#1078).
enum OpenBlockKind {
    Text(String),
    Thinking {
        text: String,
        reasoning_details: Vec<Value>,
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input_json: String,
        /// The start block carried an explicit (empty-object) `input`:
        /// provider-supplied no-arg call, not a fabricated `{}` (#1183).
        start_input_empty: bool,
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

/// Finalize one stopped block. Phantom/malformed/empty tool calls are
/// recorded in `dropped` (never run with fabricated `{}`) so ingest can
/// surface them as a fatal error instead of a silent Complete (#1183).
fn finalize_open_block(
    block: OpenBlock,
    out: &mut Vec<ContentBlock>,
    dropped: &mut Vec<String>,
    total: &mut usize,
) {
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
            ..
        } if id.is_empty() || name.is_empty() => {
            *total += id.len() + name.len();
            // Start-less/malformed start: no name/id to execute (#1080).
            crate::log_lifecycle!(
                error,
                "[ERROR] dropping phantom tool_use block at ingest: id={id:?} name={name:?} (start-less or malformed start); buffer: {}",
                tool_input_snippet(&input_json)
            );
            dropped.push(format!("phantom tool_use id={id:?} name={name:?}"));
        }
        OpenBlockKind::ToolUse {
            id,
            name,
            input_json,
            start_input_empty,
        } => {
            *total += id.len() + name.len();
            match parse_tool_input_json(&input_json) {
                ToolInputJson::Empty if start_input_empty => {
                    // Provider declared `input: {}` at start and sent no delta
                    // (the OpenAI adapter's `arguments: ""` shape): a legit
                    // no-arg call executing provider-supplied input, not a
                    // fabricated `{}` (#1183 review).
                    out.push(ContentBlock::ToolUse {
                        id,
                        name,
                        input: serde_json::json!({}),
                    });
                }
                ToolInputJson::Empty => {
                    // No arguments arrived and none were declared: never
                    // fabricate `{}` and run it.
                    crate::log_lifecycle!(
                        warn,
                        "[WARN] tool_use '{}' (id={}) has empty input_json; dropping (#1183)",
                        name,
                        id
                    );
                    dropped.push(format!("tool_use '{name}' (id={id}) has empty input_json"));
                }
                ToolInputJson::Parsed(input) => {
                    out.push(ContentBlock::ToolUse { id, name, input });
                }
                ToolInputJson::Malformed(err) => {
                    // Unparseable must NOT degrade to `{}` (no-op/destructive
                    // defaults while the model believes it succeeded).
                    crate::log_lifecycle!(
                        error,
                        "[ERROR] tool_use '{}' (id={}) has malformed input_json ({}); dropping the tool call so it cannot run with empty arguments. Buffer: {}",
                        name,
                        id,
                        err,
                        tool_input_snippet(&input_json)
                    );
                    dropped.push(format!(
                        "tool_use '{name}' (id={id}) malformed input_json: {err}"
                    ));
                }
            }
        }
        OpenBlockKind::Thinking {
            text,
            reasoning_details,
            signature,
        } => {
            // Signature is a SET (last delta wins), so count it only here —
            // counting at both capture sites would double-count retained bytes.
            if let Some(ref sig) = signature {
                *total += sig.len();
            }
            if !text.is_empty() || !reasoning_details.is_empty() || signature.is_some() {
                // Encrypted/signature-only blocks survive for replay (#1055).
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

/// Finalize blocks still open at `message_stop`, in start order, so a
/// gateway omitting `content_block_stop` cannot lose a tool call (#1078).
fn finalize_leftover_blocks(
    open_blocks: &mut Vec<OpenBlock>,
    out: &mut Vec<ContentBlock>,
    dropped: &mut Vec<String>,
    total: &mut usize,
) {
    if open_blocks.is_empty() {
        return;
    }
    crate::log_lifecycle!(
        warn,
        "[WARN] message_stop arrived with {} block(s) still open; finalizing them in start order",
        open_blocks.len()
    );
    for block in open_blocks.drain(..) {
        finalize_open_block(block, out, dropped, total);
    }
}

/// SSE stream error: retryable before any output, fatal after (#560).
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
    let _ = tx.try_send(EngineEvent::Error(err.clone()));
    StreamIngest::Fatal(err)
}

/// Ingest one turn's SSE stream. On `Fatal` the terminal `Error` event
/// was already sent to `tx`; on `Aborted` the caller sends the terminal
/// `Result` (awaited) after recording the trajectory.
#[allow(clippy::too_many_arguments)]
pub async fn ingest_stream_events(
    mut stream: UnifiedStream,
    messages: &mut Vec<Message>,
    tx: &mpsc::Sender<EngineEvent>,
    config: &QueryLoopConfig,
    total_usage: &mut Usage,
    cost_tracker: &mut CostTracker,
    timing: &mut StreamTiming,
) -> StreamIngest {
    let mut assistant_content_blocks: Vec<ContentBlock> = Vec::new();
    let mut open_blocks: Vec<OpenBlock> = Vec::new();
    let mut stop_reason: Option<String> = None;
    let mut terminal_seen = false;
    let mut emitted_output = false;
    let mut message_output_counted: u64 = 0;
    let mut total_bytes: usize = 0;
    let mut dropped_tool_calls: Vec<String> = Vec::new();
    let mut blocked_send: Option<ChunkSend> = None;

    let timeout_dur = std::time::Duration::from_secs(stream_timeout_secs(config));
    let timeout_deadline = tokio::time::Instant::now() + timeout_dur;
    let mut watchdog = StreamWatchdog::new(timeout_dur, std::time::Instant::now());
    loop {
        let watchdog_deadline = watchdog
            .next_deadline(timing)
            .map(tokio::time::Instant::from);
        let step = tokio::select! {
            result = stream.next() => StreamStep::Event(result),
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
            StreamStep::Abort => return abort_stream_ingest(messages),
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
                                let start_input_empty = content_block
                                    .get("input")
                                    .and_then(|v| v.as_object())
                                    .is_some_and(|o| o.is_empty());
                                let input_json = match content_block.get("input") {
                                    Some(v)
                                        if v.is_object()
                                            && v.as_object().is_some_and(|o| !o.is_empty()) =>
                                    {
                                        serde_json::to_string(v).unwrap_or_default()
                                    }
                                    _ => String::new(),
                                };
                                if input_json.len() > MAX_TOOL_INPUT_BYTES {
                                    return overflow_fatal(tx, "tool input");
                                }
                                total_bytes += input_json.len();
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
                                    start_input_empty,
                                }
                            }
                            "thinking" => OpenBlockKind::Thinking {
                                text: String::new(),
                                reasoning_details: Vec::new(),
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
                                        if !append_text(acc, text, &mut total_bytes) {
                                            return overflow_fatal(tx, "text block");
                                        }
                                    }
                                    if !text.is_empty() {
                                        emitted_output = true;
                                        let ev = EngineEvent::AssistantChunk {
                                            content: text.to_string(),
                                            tool_use_id: None,
                                        };
                                        if let Err(done) =
                                            send_ingest_chunk(tx, ev, config, timeout_deadline)
                                                .await
                                        {
                                            blocked_send = Some(done);
                                            break;
                                        }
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
                                                    start_input_empty: false,
                                                },
                                            });
                                            open_blocks.len() - 1
                                        });
                                    if let OpenBlockKind::ToolUse { input_json, .. } =
                                        &mut open_blocks[pos].kind
                                    {
                                        if !append_tool(input_json, partial, &mut total_bytes) {
                                            return overflow_fatal(tx, "tool input");
                                        }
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
                                        if !append_thinking(acc, t, &mut total_bytes) {
                                            return overflow_fatal(tx, "thinking block");
                                        }
                                    }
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
                                            total_bytes += entry.to_string().len();
                                            reasoning_details.push(entry.clone());
                                        }
                                    }
                                }
                                if let Some(t) = text {
                                    if !t.is_empty() {
                                        emitted_output = true;
                                        let ev = EngineEvent::ThinkingChunk {
                                            content: t.to_string(),
                                        };
                                        if let Err(done) =
                                            send_ingest_chunk(tx, ev, config, timeout_deadline)
                                                .await
                                        {
                                            blocked_send = Some(done);
                                            break;
                                        }
                                    }
                                }
                            }
                            // Signature capture is a SET (Anthropic sends the
                            // full signature once, pre-stop); replayed verbatim (#1055).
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
                        // Top-most wins (translators reuse index 0); no match = duplicate.
                        if let Some(pos) = open_blocks.iter().rposition(|b| b.index == index) {
                            let block = open_blocks.remove(pos);
                            finalize_open_block(
                                block,
                                &mut assistant_content_blocks,
                                &mut dropped_tool_calls,
                                &mut total_bytes,
                            );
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
                        message_output_counted = 0; // new message boundary (#640)
                        if let Some(input) =
                            record_start_usage(total_usage, &message, cost_tracker, &config.model)
                        {
                            if input > 0 {
                                // Clone so the lock guard drops before the disk write.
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
                        finalize_leftover_blocks(
                            &mut open_blocks,
                            &mut assistant_content_blocks,
                            &mut dropped_tool_calls,
                            &mut total_bytes,
                        );
                        // Leftover finalization adds signature/id/name bytes;
                        // the loop-tail check is skipped by this break.
                        if total_bytes > MAX_TOTAL_STREAM_BYTES {
                            return overflow_fatal(tx, "stream");
                        }
                        terminal_seen = true;
                        break;
                    }
                    ApiStreamEvent::Error { error } => {
                        let err = EngineError {
                            code: error.error_type,
                            message: error.message,
                            details: None,
                        };
                        let _ = tx.try_send(EngineEvent::Error(err.clone()));
                        return StreamIngest::Fatal(err);
                    }
                    ApiStreamEvent::Ping => {}
                }
                if total_bytes > MAX_TOTAL_STREAM_BYTES || open_blocks.len() > MAX_OPEN_BLOCKS {
                    return overflow_fatal(tx, "stream");
                }
            }
            Err(ApiError::ParseError(ref msg)) => {
                crate::log_lifecycle!(warn, "[WARN] Skipping unparseable SSE event line: {}", msg);
                continue;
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

    // A chunk send blocked by abort/timeout (#1183) ends ingest here.
    match blocked_send {
        Some(ChunkSend::Aborted) => return abort_stream_ingest(messages),
        Some(ChunkSend::Timeout) => {
            return StreamIngest::Timeout {
                first_token_ms: timing.first_token_ms,
            };
        }
        _ => {}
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

    if !dropped_tool_calls.is_empty() {
        return fatal_ingest_error(
            tx,
            "dropped_tool_call",
            format!(
                "model tool call(s) dropped at ingest: {}",
                dropped_tool_calls.join("; ")
            ),
        );
    }

    StreamIngest::Continue(IngestedTurn {
        content_blocks: assistant_content_blocks,
        stop_reason,
    })
}

#[cfg(test)]
#[path = "stream_ingest_tests.rs"]
mod tests;
