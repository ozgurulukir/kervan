use serde_json::Value;

use crate::models::message::{ApiUserMessage, ContentBlock, Message, MessageContent, Usage};
use crate::tools::executor::{ToolExecutionResult, ToolUseRequest};

/// Extract tool use requests from assistant content blocks.
pub fn extract_tool_uses(content_blocks: &[ContentBlock]) -> Vec<ToolUseRequest> {
    content_blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, name, input } => Some(ToolUseRequest {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// Extract tool result IDs from a user message content.
/// Returns a list of tool_use_id values found in tool_result blocks.
pub fn extract_tool_result_ids(user_message: &ApiUserMessage) -> Vec<String> {
    let mut ids = Vec::new();

    if let Value::Array(arr) = &user_message.content {
        for block in arr {
            if let Some(block_type) = block.get("type").and_then(|t| t.as_str()) {
                if block_type == "tool_result" {
                    if let Some(id) = block.get("tool_use_id").and_then(|v| v.as_str()) {
                        ids.push(id.to_string());
                    }
                }
            }
        }
    }

    ids
}

/// Extract text content from assistant content blocks.
pub fn extract_text(content_blocks: &[ContentBlock]) -> Option<String> {
    let texts: Vec<&str> = content_blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();

    if texts.is_empty() {
        None
    } else {
        Some(texts.join(""))
    }
}

/// Cap a tool-result string at the process-wide output threshold so raising
/// `tool_output_threshold_chars` in config actually takes effect here too.
/// Measured in characters so the guard and the `chars().take()` truncation
/// agree — a byte-based comparison would let multi-byte text slip through.
fn truncate_tool_result_text(s: &str) -> String {
    let max_chars = crate::config::tool_output_threshold();
    let total_chars = s.chars().count();
    if total_chars <= max_chars {
        return s.to_string();
    }
    format!(
        "{}\n\n[… truncated, {} total chars]",
        s.chars().take(max_chars).collect::<String>(),
        total_chars
    )
}

/// Build a user message containing tool results.
pub fn build_tool_result_message(results: &[ToolExecutionResult]) -> Message {
    let content_blocks: Vec<Value> = results
        .iter()
        .map(|r| {
            // Strip large base64 image data from tool output to avoid bloating context
            let raw_output = strip_base64_images(&r.output);
            // API requires content to be a string or array of content blocks, not an object
            let content = match &raw_output {
                Value::String(s) => Value::String(truncate_tool_result_text(s)),
                Value::Null => Value::String(String::new()),
                // Content blocks (e.g. MCP image/text arrays) must pass through
                // the same char-capped guard as strings; returning a raw clone
                // let a large array re-enter history on every turn (issue #560).
                Value::Array(arr) => {
                    let s = serde_json::to_string(arr).unwrap_or_default();
                    Value::String(truncate_tool_result_text(&s))
                }
                other => {
                    let s = serde_json::to_string(other).unwrap_or_default();
                    Value::String(truncate_tool_result_text(&s))
                }
            };
            serde_json::json!({
                "type": "tool_result",
                "tool_use_id": r.tool_use_id,
                "content": content,
                "is_error": r.is_error,
            })
        })
        .collect();

    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::Array(content_blocks),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

/// Strip large base64 image data from tool output values.
/// Replaces image content with a short placeholder to keep context small.
pub fn strip_base64_images(value: &Value) -> Value {
    match value {
        Value::String(s) => {
            // Check if this is a JSON string containing MCP image content
            if s.len() > 10_000 {
                if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                    let stripped = strip_base64_images(&parsed);
                    return Value::String(
                        serde_json::to_string(&stripped).unwrap_or_else(|_| s.clone()),
                    );
                }
                // Check for raw base64 data patterns
                if s.contains("iVBOR") || s.contains("data:image") {
                    return Value::String("[image data removed to save context]".to_string());
                }
            }
            value.clone()
        }
        Value::Object(map) => {
            let mut new_map = serde_json::Map::new();
            for (k, v) in map {
                if k == "data" {
                    if let Value::String(s) = v {
                        if s.len() > 1000 && (s.starts_with("iVBOR") || s.starts_with("/9j/")) {
                            new_map.insert(
                                k.clone(),
                                Value::String("[image: base64 data removed]".to_string()),
                            );
                            continue;
                        }
                    }
                }
                new_map.insert(k.clone(), strip_base64_images(v));
            }
            Value::Object(new_map)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(strip_base64_images).collect()),
        _ => value.clone(),
    }
}

/// Accumulate usage from a delta value into the total. Provider-supplied
/// counts are clamped per call and combined with saturating arithmetic so a
/// malformed value or a long-lived tracker can never overflow (issue #439).
pub fn accumulate_usage(total: &mut Usage, delta: &Value) {
    use crate::models::message::MAX_SINGLE_CALL_TOKENS;
    if let Some(input) = delta.get("input_tokens").and_then(|v| v.as_u64()) {
        total.input_tokens = total
            .input_tokens
            .saturating_add(input.min(MAX_SINGLE_CALL_TOKENS));
    }
    if let Some(output) = delta.get("output_tokens").and_then(|v| v.as_u64()) {
        total.output_tokens = total
            .output_tokens
            .saturating_add(output.min(MAX_SINGLE_CALL_TOKENS));
    }
    if let Some(cache_create) = delta
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64())
    {
        let slot = total.cache_creation_input_tokens.get_or_insert(0);
        *slot = slot.saturating_add(cache_create.min(MAX_SINGLE_CALL_TOKENS));
    }
    if let Some(cache_read) = delta
        .get("cache_read_input_tokens")
        .and_then(|v| v.as_u64())
    {
        let slot = total.cache_read_input_tokens.get_or_insert(0);
        *slot = slot.saturating_add(cache_read.min(MAX_SINGLE_CALL_TOKENS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::message::ApiUserMessage;
    use serde_json::json;

    fn result_with_output(output: Value) -> ToolExecutionResult {
        ToolExecutionResult {
            tool_use_id: "t1".to_string(),
            tool_name: "Test".to_string(),
            output,
            is_error: false,
        }
    }

    /// The truncation guard reads the process-wide atomic. Serialize with
    /// config's knob tests and pin it to the documented default.
    fn default_threshold_guard() -> std::sync::MutexGuard<'static, ()> {
        let guard = crate::config::tests::KNOB_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::config::set_tool_output_threshold(
            crate::config::default_tool_output_threshold_chars(),
        );
        guard
    }

    // Regression (issue #415, defect 2): the cap guard must count characters,
    // not bytes — multi-byte text under the char cap must reach the wire
    // intact instead of being truncated because its byte length overshoots.
    #[test]
    fn multibyte_string_under_char_cap_is_not_truncated() {
        let _threshold = default_threshold_guard();
        // 150_000 four-byte chars = 600_000 bytes: over the old byte guard,
        // but comfortably under the 200_000 char cap.
        let s = "😀".repeat(150_000);
        let msg = build_tool_result_message(&[result_with_output(Value::String(s))]);
        let MessageContent::User { message, .. } = msg.content else {
            panic!("expected user message");
        };
        let content = &message.content[0]["content"];
        let rendered = content.as_str().unwrap();
        assert_eq!(rendered.chars().count(), 150_000);
        assert!(!rendered.contains("truncated"));
    }

    #[test]
    fn oversized_string_is_truncated_at_char_boundary_with_char_count() {
        let _threshold = default_threshold_guard();
        let s = "a".repeat(250_000);
        let msg = build_tool_result_message(&[result_with_output(Value::String(s))]);
        let MessageContent::User { message, .. } = msg.content else {
            panic!("expected user message");
        };
        let rendered = message.content[0]["content"].as_str().unwrap();
        let marker = "[… truncated, 250000 total chars]";
        assert!(rendered.contains(marker), "marker missing: {rendered}");
        // Payload body + marker: body is exactly MAX chars plus the marker.
        let body = rendered.trim_end_matches(marker).trim_end();
        assert_eq!(
            body.chars().count(),
            crate::config::default_tool_output_threshold_chars()
        );
    }

    #[test]
    fn oversized_serialized_object_is_truncated_with_char_count() {
        let _threshold = default_threshold_guard();
        let obj = json!({"data": "x".repeat(250_000)});
        let msg = build_tool_result_message(&[result_with_output(obj)]);
        let MessageContent::User { message, .. } = msg.content else {
            panic!("expected user message");
        };
        let rendered = message.content[0]["content"].as_str().unwrap();
        assert!(rendered.contains("truncated"));
        assert!(rendered.contains("total chars"));
    }

    #[test]
    fn tool_result_blocks_carry_ids() {
        let msg = build_tool_result_message(&[result_with_output(json!("hi"))]);
        let MessageContent::User { message, .. } = msg.content else {
            panic!("expected user message");
        };
        assert_eq!(message.content[0]["type"], "tool_result");
        assert_eq!(message.content[0]["tool_use_id"], "t1");
        let _: &ApiUserMessage = &message; // schema shape stays intact
    }

    // Regression (issue #560): array-shaped tool results must be serialized
    // and capped, not passed through at full size.
    #[test]
    fn oversized_array_is_truncated_with_char_count() {
        let _threshold = default_threshold_guard();
        let arr = json!(["x".repeat(250_000), "second block"]);
        let msg = build_tool_result_message(&[result_with_output(arr)]);
        let MessageContent::User { message, .. } = msg.content else {
            panic!("expected user message");
        };
        let rendered = message.content[0]["content"].as_str().unwrap();
        assert!(rendered.contains("truncated"), "marker missing");
        assert!(rendered.contains("total chars"));
        // The array is now a JSON string, not a raw array value.
        assert!(rendered.starts_with('['));
    }

    /// Regression (issue #439): accumulation near `u64::MAX` saturates in
    /// both debug and release instead of panicking or wrapping to zero.
    #[test]
    fn accumulate_usage_saturates_near_u64_max() {
        let mut total = Usage {
            input_tokens: u64::MAX - 10,
            output_tokens: u64::MAX - 5,
            cache_creation_input_tokens: Some(u64::MAX - 1),
            cache_read_input_tokens: Some(u64::MAX - 2),
        };
        accumulate_usage(
            &mut total,
            &json!({
                "input_tokens": u64::MAX,
                "output_tokens": u64::MAX,
                "cache_creation_input_tokens": u64::MAX,
                "cache_read_input_tokens": u64::MAX,
            }),
        );
        assert_eq!(total.input_tokens, u64::MAX);
        assert_eq!(total.output_tokens, u64::MAX);
        assert_eq!(total.cache_creation_input_tokens, Some(u64::MAX));
        assert_eq!(total.cache_read_input_tokens, Some(u64::MAX));
    }
}
