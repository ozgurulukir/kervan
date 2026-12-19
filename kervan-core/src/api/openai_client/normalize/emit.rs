//! Boundary emission for the OpenAI adapter (#1055 slice 3):
//! maps each [`NormalizedEvent`] to the `ApiStreamEvent` item the
//! `UnifiedClient` stream surface carries. The Anthropic-dialect
//! details (zeroed usage on finish deltas, `stop_reason` mapping)
//! live here and only here.

use serde_json::json;

use super::{ApiError, ApiStreamEvent, NormalizedEvent};

/// Map one normalized event to the boundary `ApiStreamEvent` item.
pub(crate) fn emit_normalized(event: NormalizedEvent) -> Result<ApiStreamEvent, ApiError> {
    Ok(match event {
        NormalizedEvent::Error(e) => return Err(e),
        NormalizedEvent::MessageStart { id, model } => ApiStreamEvent::MessageStart {
            message: json!({
                "id": id,
                "model": model,
                "usage": {"input_tokens": 0, "output_tokens": 0},
            }),
        },
        NormalizedEvent::TextStart { index } => ApiStreamEvent::ContentBlockStart {
            index,
            content_block: json!({"type": "text", "text": ""}),
        },
        NormalizedEvent::TextDelta { index, text } => ApiStreamEvent::ContentBlockDelta {
            index,
            delta: json!({"type": "text_delta", "text": text}),
        },
        NormalizedEvent::ThinkingStart => ApiStreamEvent::ContentBlockStart {
            index: 0,
            content_block: json!({"type": "thinking", "thinking": ""}),
        },
        NormalizedEvent::ThinkingDelta { text, detail } => {
            let mut delta = json!({"type": "thinking_delta", "thinking": text});
            if let Some(detail) = detail {
                delta["reasoning_details"] = json!([detail]);
            }
            ApiStreamEvent::ContentBlockDelta { index: 0, delta }
        }
        NormalizedEvent::ToolStart { index, id, name } => ApiStreamEvent::ContentBlockStart {
            index,
            content_block: json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": {},
            }),
        },
        NormalizedEvent::ToolDelta {
            index,
            partial_json,
        } => ApiStreamEvent::ContentBlockDelta {
            index,
            delta: json!({"type": "input_json_delta", "partial_json": partial_json}),
        },
        NormalizedEvent::BlockStop { index } => ApiStreamEvent::ContentBlockStop { index },
        NormalizedEvent::Usage {
            input_tokens,
            output_tokens,
            cache_read_input_tokens,
        } => ApiStreamEvent::MessageDelta {
            delta: json!({}),
            // Omit the bucket when the cached count is absent or zero so
            // streams without the detail field keep their previous usage
            // shape. Ingest reads this exact key into
            // `Usage::cache_read_input_tokens` for costing.
            usage: if cache_read_input_tokens > 0 {
                json!({
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                    "cache_read_input_tokens": cache_read_input_tokens,
                })
            } else {
                json!({
                    "input_tokens": input_tokens,
                    "output_tokens": output_tokens,
                })
            },
        },
        NormalizedEvent::Finish { reason } => {
            let stop_reason = match reason.as_str() {
                "stop" => "end_turn",
                "tool_calls" => "tool_use",
                "length" => "max_tokens",
                "content_filter" => "end_turn",
                other => other,
            };
            ApiStreamEvent::MessageDelta {
                delta: json!({"stop_reason": stop_reason}),
                usage: json!({"input_tokens": 0, "output_tokens": 0}),
            }
        }
        NormalizedEvent::MessageStop => ApiStreamEvent::MessageStop,
    })
}
