//! Pure message shrinking/tail-budget logic for transcript maintenance.

mod pairing;

use pairing::{
    bound_retained_unit, replace_oversized_tool_payloads, retained_unit_start,
    strip_orphan_tool_results,
};

use serde_json::Value;

use crate::engine::transcript_persist;
use crate::models::message::{ContentBlock, Message, MessageContent, SystemSubtype};

/// Bytes reserved for the boundary marker when selecting the retained tail.
const BOUNDARY_RESERVE: usize = 1024;

/// Keep the newest messages that fit `max_bytes` (with a boundary marker when
/// anything was dropped or truncated), trimming oversized messages first.
pub fn compact_messages_for_budget(
    messages: &[Message],
    max_bytes: usize,
    single_cap: usize,
) -> (Vec<Message>, usize, usize) {
    let mut candidates: Vec<(Message, usize)> = Vec::with_capacity(messages.len());
    let mut truncated = 0usize;
    for message in messages {
        let (shrunk, was_truncated) = shrink_message(message, single_cap.max(256));
        if was_truncated {
            truncated += 1;
        }
        let entries = transcript_persist::entries_from_messages(std::slice::from_ref(&shrunk));
        let Some(entry) = entries.first() else {
            continue;
        };
        let size = serde_json::to_string(entry)
            .map(|line| line.len() + 1)
            .unwrap_or(max_bytes);
        candidates.push((shrunk, size));
    }
    if candidates.is_empty() {
        return (Vec::new(), 0, 0);
    }
    let available = max_bytes.saturating_sub(BOUNDARY_RESERVE).max(1);
    let mut start = candidates.len();
    let mut used = 0usize;
    while start > 0 {
        let end = start - 1;
        let unit_start = retained_unit_start(&candidates, end);
        let unit_size: usize = candidates[unit_start..start]
            .iter()
            .map(|(_, size)| size)
            .sum();
        if start == candidates.len() || used + unit_size <= available {
            used += unit_size;
            start = unit_start;
        } else {
            break;
        }
    }
    let mut retained: Vec<Message> = candidates
        .into_iter()
        .skip(start)
        .map(|(message, _)| message)
        .collect();
    let mut dropped = start;
    dropped += strip_orphan_tool_results(&mut retained);
    truncated += bound_retained_unit(&mut retained, available);
    let mut out = Vec::with_capacity(retained.len() + 1);
    if dropped > 0 || truncated > 0 {
        out.push(boundary_message(dropped, truncated, messages.len()));
    }
    out.extend(retained);
    (out, dropped, truncated)
}

fn boundary_message(dropped: usize, truncated: usize, total: usize) -> Message {
    let mut details = format!("{dropped} earlier message(s) omitted");
    if truncated > 0 {
        details.push_str(&format!("; {truncated} oversized message(s) truncated"));
    }
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::System {
            subtype: SystemSubtype::CompactBoundary,
            content: format!(
                "[Transcript compacted: {details} to bound transcript size (of {total} messages). The full prior transcript is no longer retained on disk.]"
            ),
        },
    }
}

fn shrink_message(message: &Message, cap: usize) -> (Message, bool) {
    let Ok(before) = serde_json::to_string(message) else {
        return (message.clone(), false);
    };
    if before.len() <= cap {
        return (message.clone(), false);
    }
    let mut out = message.clone();
    let limit = (cap / 4).max(256);
    match &mut out.content {
        MessageContent::User {
            message,
            tool_use_result,
            ..
        } => {
            shrink_user_value(&mut message.content, limit);
            if let Some(result) = tool_use_result {
                shrink_json_strings(&mut result.output, limit);
            }
        }
        MessageContent::Assistant { message, .. } => {
            for block in &mut message.content {
                match block {
                    ContentBlock::Text { text } => *text = truncate_text(text, limit),
                    ContentBlock::Thinking {
                        thinking,
                        reasoning_details,
                        signature,
                    } => {
                        *thinking = truncate_text(thinking, limit);
                        if reasoning_details
                            .as_ref()
                            .is_some_and(|value| serialized_len(value) > limit)
                        {
                            *reasoning_details = None;
                        }
                        if signature.as_ref().is_some_and(|s| s.len() > limit) {
                            *signature = None;
                        }
                    }
                    ContentBlock::ToolUse { input, .. } => shrink_json_strings(input, limit),
                    ContentBlock::Image { source } => {
                        if source.data.len() > limit {
                            *block = ContentBlock::Text {
                                text: format!(
                                    "[image attachment omitted by maintenance: {} bytes]",
                                    source.data.len()
                                ),
                            };
                        }
                    }
                    ContentBlock::Document { source } => {
                        if source.data.len() > limit {
                            *block = ContentBlock::Text {
                                text: format!(
                                    "[document attachment omitted by maintenance: {} bytes]",
                                    source.data.len()
                                ),
                            };
                        }
                    }
                }
            }
        }
        MessageContent::System { content, .. } => *content = truncate_text(content, limit),
        MessageContent::Progress { data, .. } => shrink_json_strings(data, limit),
    }
    if serialized_len(&out) > cap {
        // Tool payloads keep their pairing blocks/ids; only the payload
        // content is replaced with a marker (see pairing.rs).
        replace_oversized_tool_payloads(&mut out);
    }
    if serialized_len(&out) > cap {
        let role = match &message.content {
            MessageContent::User { .. } => "user",
            MessageContent::Assistant { .. } => "assistant",
            MessageContent::System { .. } => "system",
            MessageContent::Progress { .. } => "progress",
        };
        out.content = MessageContent::System {
            subtype: SystemSubtype::CompactBoundary,
            content: format!(
                "[Transcript maintenance replaced an oversized {role} message ({} bytes) with this marker.]",
                serialized_len(message)
            ),
        };
    }
    let was_truncated = serde_json::to_string(&out)
        .map(|after| after != before)
        .unwrap_or(true);
    (out, was_truncated)
}

fn serialized_len(value: &impl serde::Serialize) -> usize {
    serde_json::to_string(value).map(|s| s.len()).unwrap_or(0)
}

fn shrink_user_value(value: &mut Value, limit: usize) {
    match value {
        Value::String(text) if text.len() > limit => *text = truncate_text(text, limit),
        Value::Array(blocks) => {
            for block in blocks {
                let Some(map) = block.as_object_mut() else {
                    shrink_json_strings(block, limit);
                    continue;
                };
                let kind = map
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if matches!(kind.as_str(), "image" | "document") {
                    let data_len = map
                        .get("source")
                        .and_then(|source| source.get("data"))
                        .and_then(Value::as_str)
                        .map(str::len);
                    if data_len.is_some_and(|len| len > limit) {
                        *block = serde_json::json!({
                            "type": "text",
                            "text": format!(
                                "[{kind} attachment omitted by maintenance: {} bytes]",
                                data_len.unwrap_or(0)
                            ),
                        });
                        continue;
                    }
                }
                if let Some(Value::String(text)) = map.get_mut("text") {
                    if text.len() > limit {
                        let shortened = truncate_text(text, limit);
                        *text = shortened;
                    }
                }
                if kind == "tool_result" {
                    if let Some(content) = map.get_mut("content") {
                        shrink_user_value(content, limit);
                    }
                }
                for (key, field) in map.iter_mut() {
                    if matches!(key.as_str(), "tool_use_id" | "type" | "content" | "text") {
                        continue;
                    }
                    shrink_json_strings(field, limit);
                }
            }
        }
        other => shrink_json_strings(other, limit),
    }
}

fn shrink_json_strings(value: &mut Value, limit: usize) {
    match value {
        Value::String(text) if text.len() > limit => *text = truncate_text(text, limit),
        Value::Array(items) => {
            for item in items {
                shrink_json_strings(item, limit);
            }
        }
        Value::Object(map) => {
            for (key, field) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "tool_use_id"
                        | "id"
                        | "type"
                        | "role"
                        | "media_type"
                        | "source_type"
                        | "subtype"
                        | "name"
                ) {
                    continue;
                }
                shrink_json_strings(field, limit);
            }
        }
        _ => {}
    }
}

fn truncate_text(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    const SUFFIX_RESERVE: usize = 64;
    if limit <= SUFFIX_RESERVE {
        return format!("[... {} bytes omitted ...]", text.len());
    }
    let mut end = limit - SUFFIX_RESERVE;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[... {} bytes omitted by session maintenance ...]",
        &text[..end],
        text.len() - end
    )
}
