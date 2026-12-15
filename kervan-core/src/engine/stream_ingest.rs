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
                                        if reasoning_details.len() >= MAX_REASONING_DETAIL_ENTRIES {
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
                                        *signature = Some(cap_signature(sig, "signature_delta"));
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
        }
    }

    /// (#1055) A `content_block_start` seed signature must be bounded
    /// by the same cap as `signature_delta`: oversized seeds truncate
    /// to `MAX_SIGNATURE_CHARS`, a normal seed survives verbatim, and
    /// an empty seed stays `None` (the empty-filter is preserved).
    #[tokio::test]
    async fn signature_seed_is_capped_and_normal_seed_preserved() {
        let oversized = "a".repeat(MAX_SIGNATURE_CHARS + 100);
        let frames = [
            sse(
                r#"{"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}"#,
            ),
            sse(&format!(
                r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"thinking","thinking":"","signature":"{oversized}"}}}}"#
            )),
            sse(
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"plan-a"}}"#,
            ),
            sse(r#"{"type":"content_block_stop","index":0}"#),
            sse(
                r#"{"type":"content_block_start","index":1,"content_block":{"type":"thinking","thinking":"","signature":"sig-seed"}}"#,
            ),
            sse(
                r#"{"type":"content_block_delta","index":1,"delta":{"type":"thinking_delta","thinking":"plan-b"}}"#,
            ),
            sse(r#"{"type":"content_block_stop","index":1}"#),
            sse(
                r#"{"type":"content_block_start","index":2,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
            ),
            sse(
                r#"{"type":"content_block_delta","index":2,"delta":{"type":"thinking_delta","thinking":"plan-c"}}"#,
            ),
            sse(r#"{"type":"content_block_stop","index":2}"#),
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

        match result {
            StreamIngest::Continue(turn) => {
                assert_eq!(turn.content_blocks.len(), 3);
                let signatures: Vec<Option<String>> = turn
                    .content_blocks
                    .iter()
                    .map(|b| match b {
                        ContentBlock::Thinking { signature, .. } => signature.clone(),
                        other => panic!("expected thinking block, got {other:?}"),
                    })
                    .collect();
                let capped = signatures[0].as_deref().expect("oversized seed kept");
                assert_eq!(
                    capped.chars().count(),
                    16_384,
                    "oversized seed must truncate at the ingest cap (#1139 literal pin)"
                );
                assert!(capped.chars().all(|c| c == 'a'));
                assert_eq!(
                    signatures[1].as_deref(),
                    Some("sig-seed"),
                    "normal seed survives verbatim"
                );
                assert_eq!(signatures[2], None, "empty seed stays None");
            }
            StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
            StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
            StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        }
    }

    /// (#1139) An oversized `signature_delta` must be bounded by the
    /// same cap as the `content_block_start` seed (#1055): ingest
    /// truncates to `MAX_SIGNATURE_CHARS`, so an unbounded provider
    /// stream cannot grow the persisted block without limit.
    #[tokio::test]
    async fn oversized_signature_delta_is_capped() {
        // #1139: oversized input and expected length are literals, NOT
        // derived from MAX_SIGNATURE_CHARS — a test built from the
        // constant cannot catch the constant being raised/removed.
        let oversized = "a".repeat(16_384 + 100);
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
            sse(&format!(
                r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"signature_delta","signature":"{oversized}"}}}}"#
            )),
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

        match result {
            StreamIngest::Continue(turn) => {
                assert_eq!(turn.content_blocks.len(), 1);
                match &turn.content_blocks[0] {
                    ContentBlock::Thinking {
                        thinking,
                        signature,
                        ..
                    } => {
                        assert_eq!(thinking, "plan");
                        let capped = signature.as_deref().expect("oversized delta kept");
                        assert_eq!(
                            capped.chars().count(),
                            16_384,
                            "oversized signature_delta must truncate at the ingest cap (#1139 literal pin)"
                        );
                        assert!(capped.chars().all(|c| c == 'a'));
                    }
                    other => panic!("expected thinking block, got {other:?}"),
                }
            }
            StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
            StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
            StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
        }
    }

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

        let turn = match result {
            StreamIngest::Continue(turn) => turn,
            StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
            StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
            StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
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

        let turn = match result {
            StreamIngest::Continue(turn) => turn,
            StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
            StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
            StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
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

        let turn = match result {
            StreamIngest::Continue(turn) => turn,
            StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
            StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
            StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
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
                    Some(false),
                    "encrypted-only reasoning must not count as emitted output"
                );
            }
            StreamIngest::Continue(_) => panic!("bare EOF reported as Continue"),
            StreamIngest::Aborted => panic!("bare EOF reported as Aborted"),
            StreamIngest::Fatal(_) => panic!("bare EOF reported as Fatal"),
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
            sse(
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":""}}"#,
            ),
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

        match result {
            StreamIngest::Continue(turn) => {
                assert!(
                    turn.content_blocks
                        .iter()
                        .all(|b| !matches!(b, ContentBlock::ToolUse { .. })),
                    "phantom tool block must be dropped, got {:?}",
                    turn.content_blocks
                );
            }
            StreamIngest::RetryableError(_) => panic!("expected Continue, got RetryableError"),
            StreamIngest::Aborted => panic!("expected Continue, got Aborted"),
            StreamIngest::Fatal(_) => panic!("expected Continue, got Fatal"),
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
