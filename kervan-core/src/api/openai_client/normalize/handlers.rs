//! Per-choice delta handlers for [`Normalizer`] (#1055 slice 3).
//!
//! Bodies are the former `OpenAiSseStream` handlers moved verbatim,
//! with `ApiStreamEvent` pushes replaced by `NormalizedEvent`
//! pushes. Ordering, index juggling, and dedup rules are unchanged.

use serde_json::Value;

use super::super::detail_text;
use super::{NormalizedEvent, Normalizer, ToolCallState};

impl Normalizer {
    /// Handle a text content delta: open/close blocks as needed, emit text.
    pub(super) fn handle_text_delta(&mut self, delta: &Value, events: &mut Vec<NormalizedEvent>) {
        // Text content
        if let Some(content) = delta.get("content").and_then(|c| c.as_str()) {
            if !content.is_empty() {
                // If we were in thinking mode, close thinking block first
                if self.in_thinking {
                    events.push(NormalizedEvent::BlockStop { index: 0 });
                    self.in_thinking = false;
                    self.content_index = 1;
                }
                // Emit the text block start on first text
                if !self.text_started && self.tool_call_states.is_empty() {
                    events.push(NormalizedEvent::TextStart {
                        index: self.content_index,
                    });
                    self.text_started = true;
                    self.text_block_index = self.content_index;
                    self.content_index += 1;
                }
                events.push(NormalizedEvent::TextDelta {
                    index: self.text_block_index,
                    text: content.to_string(),
                });
            }
        }
    }

    /// Emit one thinking delta, opening the thinking block on first use.
    /// `detail` carries the raw provider entry (OpenRouter
    /// `reasoning_details`) for verbatim replay (#1055); encrypted
    /// entries have no readable text, so a detail alone (empty
    /// `reasoning`) still emits.
    fn push_reasoning_delta(
        &mut self,
        reasoning: &str,
        detail: Option<&Value>,
        events: &mut Vec<NormalizedEvent>,
    ) {
        if reasoning.is_empty() && detail.is_none() {
            return;
        }
        if !self.in_thinking {
            events.push(NormalizedEvent::ThinkingStart);
            self.in_thinking = true;
        }
        events.push(NormalizedEvent::ThinkingDelta {
            text: reasoning.to_string(),
            detail: detail.cloned(),
        });
    }

    /// Handle reasoning deltas across OpenAI-compatible dialects:
    /// DeepSeek's `reasoning_content`, OpenRouter's plaintext `reasoning`,
    /// and OpenRouter's structured `reasoning_details` (`reasoning.text` /
    /// `reasoning.summary` entries; encrypted entries have no readable
    /// text and are skipped).
    ///
    /// A single delta can carry the same reasoning twice — once as the
    /// plaintext field and once inside `reasoning_details` — so the
    /// structured entries win and the plaintext field is only used when
    /// no detail yielded text; emitting both would duplicate the
    /// thinking text in the transcript and on replay.
    pub(super) fn handle_reasoning_delta(
        &mut self,
        delta: &Value,
        events: &mut Vec<NormalizedEvent>,
    ) {
        let mut emitted_detail = false;
        if let Some(details) = delta.get("reasoning_details").and_then(|d| d.as_array()) {
            for detail in details {
                let text = detail_text(detail);
                if !text.is_empty() {
                    emitted_detail = true;
                }
                // Raw entry rides the delta even when it has no
                // readable text (encrypted), so ingest can preserve
                // it for verbatim OpenRouter replay (#1055).
                self.push_reasoning_delta(&text, Some(detail), events);
            }
        }
        if !emitted_detail {
            if let Some(reasoning) = delta
                .get("reasoning_content")
                .and_then(|c| c.as_str())
                .or_else(|| delta.get("reasoning").and_then(|c| c.as_str()))
            {
                self.push_reasoning_delta(reasoning, None, events);
            }
        }
    }

    /// Handle streamed tool-call deltas: maintain tool call state, emit
    /// block start/stop transitions and argument deltas.
    pub(super) fn handle_tool_call_deltas(
        &mut self,
        delta: &Value,
        events: &mut Vec<NormalizedEvent>,
    ) {
        // Tool calls
        if let Some(tool_calls) = delta.get("tool_calls").and_then(|tc| tc.as_array()) {
            for tc in tool_calls {
                let tc_index = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                let tc_id = tc
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let func = &tc["function"];
                let name = func
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args_chunk = func.get("arguments").and_then(|v| v.as_str()).unwrap_or("");

                // Ensure we have a state for this tool call
                while self.tool_call_states.len() <= tc_index {
                    let idx = self.content_index + self.tool_call_states.len() as u32;
                    self.tool_call_states.push(ToolCallState {
                        index: idx,
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                        started: false,
                    });
                }

                let state = &mut self.tool_call_states[tc_index];
                if !tc_id.is_empty() {
                    state.id = tc_id;
                }
                if !name.is_empty() {
                    state.name = name;
                }
                state.arguments.push_str(args_chunk);

                // Emit the tool block start on first chunk for this tool call
                if !state.started {
                    // Close thinking block if open
                    if self.in_thinking {
                        events.push(NormalizedEvent::BlockStop { index: 0 });
                        self.in_thinking = false;
                    }
                    // Close text block if open
                    if self.text_started && tc_index == 0 {
                        events.push(NormalizedEvent::BlockStop {
                            index: self.text_block_index,
                        });
                        self.text_started = false;
                    } else if self.content_index == 1 && tc_index == 0 {
                        events.push(NormalizedEvent::BlockStop { index: 0 });
                    }
                    state.started = true;
                    events.push(NormalizedEvent::ToolStart {
                        index: state.index,
                        id: state.id.clone(),
                        name: state.name.clone(),
                    });
                }

                // Emit argument delta
                if !args_chunk.is_empty() {
                    events.push(NormalizedEvent::ToolDelta {
                        index: state.index,
                        partial_json: args_chunk.to_string(),
                    });
                }
            }
        }
    }

    /// Handle a finish_reason: close open blocks and emit the finish
    /// event. Its usage stays zeroed at emission so a chunk carrying
    /// both a finish reason and usage is not counted twice (#437).
    pub(super) fn handle_finish_reason(
        &mut self,
        finish_reason: Option<&str>,
        events: &mut Vec<NormalizedEvent>,
    ) {
        // Finish reason
        if let Some(reason) = finish_reason {
            self.finish_reason_seen = true;
            // Close open thinking block
            if self.in_thinking {
                events.push(NormalizedEvent::BlockStop { index: 0 });
                self.in_thinking = false;
            }
            // Close open text block
            if self.text_started {
                events.push(NormalizedEvent::BlockStop {
                    index: self.text_block_index,
                });
                self.text_started = false;
            } else if self.content_index == 1 && self.tool_call_states.is_empty() {
                events.push(NormalizedEvent::BlockStop { index: 0 });
            }

            events.push(NormalizedEvent::Finish {
                reason: reason.to_string(),
            });
        }
    }
}
