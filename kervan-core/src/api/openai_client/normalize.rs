//! Provider-native SSE normalization for the OpenAI adapter
//! (#1055 slice 3).
//!
//! [`Normalizer`] consumes one raw `data:` payload per call and
//! produces [`NormalizedEvent`]s in provider-native vocabulary
//! (text/thinking/tool deltas, finish reasons, usage). The explicit
//! normalization state below is the former `OpenAiSseStream` fields
//! and handlers, moved verbatim: same event order per choice
//! (text → reasoning → tool calls → finish), same index juggling,
//! same dedup rules (reasoning carried as both plaintext and
//! `reasoning_details` emits once; finish-reason usage stays zeroed
//! so `usage` is never double-counted).
//!
//! [`emit_normalized`] is the thin boundary emitter mapping each
//! normalized event to an `ApiStreamEvent` at the
//! `UnifiedClient`-facing stream surface. Downstream
//! (`stream_ingest` and beyond) is untouched. Behavior freezes,
//! pinned by the #437/#560/#1079 regressions: interleaved
//! reasoning/tool ordering, encrypted-only reasoning deltas,
//! finish-then-EOF terminal synthesis (bare EOF is not terminal),
//! and parallel tool-call drain.

use serde_json::Value;

use super::{ApiError, ApiStreamEvent};
use crate::{api::error_scrub::scrub_error_body, mesh::wire_scrubber::WireScrubber};

mod emit;
mod handlers;

pub(super) use emit::emit_normalized;

/// One normalized OpenAI-stream event, before Anthropic-dialect
/// emission. Construction sites and order are the normalization
/// state machine in this module and `handlers`.
pub(super) enum NormalizedEvent {
    MessageStart {
        id: Value,
        model: Value,
    },
    TextStart {
        index: u32,
    },
    TextDelta {
        index: u32,
        text: String,
    },
    ThinkingStart,
    ThinkingDelta {
        text: String,
        detail: Option<Value>,
    },
    ToolStart {
        index: u32,
        id: String,
        name: String,
    },
    ToolDelta {
        index: u32,
        partial_json: String,
    },
    BlockStop {
        index: u32,
    },
    /// Usage-carrying event (emitted once per stream, independent
    /// of `choices`).
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        /// Cached prompt tokens, a subset of the provider's `prompt_tokens`
        /// but disjoint from the emitted `input_tokens` (the uncached
        /// remainder). Carried so ingest can attribute them to the cache-read
        /// bucket instead of losing the count (#1196).
        cache_read_input_tokens: u64,
    },
    /// Provider `finish_reason`, unmapped (the emitter owns the
    /// Anthropic `stop_reason` mapping).
    Finish {
        reason: String,
    },
    MessageStop,
    Error(ApiError),
}

/// Per-tool-call accumulation state, indexed by the provider's
/// `tool_calls[].index`.
struct ToolCallState {
    index: u32,
    id: String,
    name: String,
    started: bool,
}

/// Explicit normalization state for one OpenAI SSE stream.
pub(super) struct Normalizer {
    /// Configured-secret scrubber for mid-stream provider error frames
    /// (#1250); installed by `OpenAiSseStream::with_scrubber`.
    pub(super) scrubber: WireScrubber,
    sent_message_start: bool,
    content_index: u32,
    tool_call_states: Vec<ToolCallState>,
    /// Terminal for chunk translation: set by `[DONE]` and by a
    /// mid-stream provider error. Mirrored onto the stream's
    /// `finished` flag by the boundary adapter.
    pub(super) finished: bool,
    usage_emitted: bool,
    in_thinking: bool,
    text_started: bool,
    text_block_index: u32,
    /// True once a chunk carried a non-null `finish_reason`. Some
    /// OpenAI-compatible providers end the stream there without
    /// sending the `[DONE]` sentinel; EOF must then be treated as
    /// terminal (#560).
    pub(super) finish_reason_seen: bool,
}

impl Normalizer {
    pub(super) fn new() -> Self {
        Self {
            scrubber: WireScrubber::default(),
            sent_message_start: false,
            content_index: 0,
            tool_call_states: Vec::new(),
            finished: false,
            usage_emitted: false,
            in_thinking: false,
            text_started: false,
            text_block_index: 0,
            finish_reason_seen: false,
        }
    }

    /// Parse one OpenAI SSE `data:` payload into normalized events.
    /// Dispatcher order is load-bearing and unchanged: `[DONE]`
    /// before JSON parse, provider `error` before message start,
    /// per-choice text → reasoning → tool calls → finish, then
    /// top-level `usage` outside the choice loop.
    pub(super) fn normalize_chunk(&mut self, data: &str) -> Vec<NormalizedEvent> {
        let mut events = Vec::new();

        if data == "[DONE]" {
            self.handle_done(&mut events);
            return events;
        }

        let chunk: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(e) => {
                events.push(NormalizedEvent::Error(ApiError::ParseError(format!(
                    "Invalid JSON: {}",
                    e
                ))));
                return events;
            }
        };

        // Mid-stream provider errors arrive as a top-level `error` object
        // on an otherwise-200 stream (OpenRouter does this). Surface them
        // as a stream error instead of silently truncating the turn.
        if let Some(err) = chunk.get("error") {
            if !err.is_null() {
                let raw = err
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("provider stream error");
                // Scrub before truncating (#1250) so a secret straddling the
                // 200-char cut cannot leak as a partial fragment.
                let scrubbed = scrub_error_body(&self.scrubber, raw);
                let truncated: String = scrubbed.chars().take(200).collect();
                self.finished = true;
                events.push(NormalizedEvent::Error(ApiError::HttpError {
                    status: 502,
                    message: format!("provider stream error: {}", truncated),
                }));
                return events;
            }
        }

        // Emit message_start on first chunk
        if !self.sent_message_start {
            self.handle_message_start(&chunk, &mut events);
        }

        let choices = chunk.get("choices").and_then(|c| c.as_array());
        if let Some(choices) = choices {
            for choice in choices {
                let delta = &choice["delta"];
                let finish_reason = choice.get("finish_reason").and_then(|v| v.as_str());

                self.handle_text_delta(delta, &mut events);
                self.handle_reasoning_delta(delta, &mut events);
                self.handle_tool_call_deltas(delta, &mut events);
                self.handle_finish_reason(finish_reason, &mut events);
            }
        }

        // The final chunk carries top-level `usage` with an empty `choices`
        // array. Emit it independently so accounting works for every
        // OpenAI-compatible provider (issue #437).
        self.handle_usage(&chunk, &mut events);

        events
    }

    /// Close every open content block (thinking, text and tool calls).
    /// Idempotent: a second call emits nothing (issue #437).
    pub(super) fn close_open_blocks(&mut self) -> Vec<NormalizedEvent> {
        let mut events = Vec::new();
        if self.in_thinking {
            events.push(NormalizedEvent::BlockStop { index: 0 });
            self.in_thinking = false;
        }
        if self.text_started {
            events.push(NormalizedEvent::BlockStop {
                index: self.text_block_index,
            });
            self.text_started = false;
        }
        for tc in &mut self.tool_call_states {
            if tc.started {
                events.push(NormalizedEvent::BlockStop { index: tc.index });
                tc.started = false;
            }
        }
        events
    }

    /// Handle the `[DONE]` sentinel: stop open blocks, then emit message_stop.
    fn handle_done(&mut self, events: &mut Vec<NormalizedEvent>) {
        if self.finished {
            return;
        }
        events.extend(self.close_open_blocks());
        events.push(NormalizedEvent::MessageStop);
        self.finished = true;
    }

    /// Emit the top-level `usage` object exactly once, independent of
    /// `choices`. OpenAI-compatible providers send it in a final chunk whose
    /// `choices` array is empty, so reading usage only inside the choice loop
    /// drops all token accounting (issue #437).
    fn handle_usage(&mut self, chunk: &Value, events: &mut Vec<NormalizedEvent>) {
        if self.usage_emitted {
            return;
        }
        let Some(usage) = chunk.get("usage") else {
            return;
        };
        let input = usage
            .get("prompt_tokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(|v| v.as_u64());
        let output = usage
            .get("completion_tokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(|v| v.as_u64());
        if input.is_none() && output.is_none() {
            return;
        }
        // OpenAI's `cached_tokens` is a subset of `prompt_tokens`, while the
        // engine-facing usage shape (shared with Anthropic) has disjoint input
        // and cache-read buckets. Report only the uncached remainder as input
        // so each token is charged once and telemetry does not double-count it.
        // Both spellings are accepted: no captured provider chunk in the repo
        // settles the dialect, and the OpenAI-native name wins when both are
        // present (#1196).
        let cache_read = usage
            .get("prompt_tokens_details")
            .and_then(|details| details.get("cached_tokens"))
            .or_else(|| {
                usage
                    .get("input_tokens_details")
                    .and_then(|details| details.get("cached_tokens"))
            })
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let uncached_input = input.unwrap_or(0).saturating_sub(cache_read);
        self.usage_emitted = true;
        events.push(NormalizedEvent::Usage {
            input_tokens: uncached_input,
            output_tokens: output.unwrap_or(0),
            cache_read_input_tokens: cache_read,
        });
    }

    /// Emit message_start from the first chunk (id and model only). Usage is
    /// delivered separately by `handle_usage` — it is never present in the
    /// first chunk (issue #437).
    fn handle_message_start(&mut self, chunk: &Value, events: &mut Vec<NormalizedEvent>) {
        self.sent_message_start = true;
        events.push(NormalizedEvent::MessageStart {
            id: chunk.get("id").cloned().unwrap_or(Value::Null),
            model: chunk.get("model").cloned().unwrap_or(Value::Null),
        });
    }
}
