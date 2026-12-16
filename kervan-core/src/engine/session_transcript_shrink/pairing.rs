//! Tool-call pairing helpers for transcript shrinking.

use serde_json::Value;

use std::collections::HashSet;

use crate::models::message::{ContentBlock, Message, MessageContent};

/// Start index of the newest atomic tool unit ending at `idx`: a user
/// `tool_result` message pulls its matching assistant `tool_use` message and
/// everything between them into the same retained unit.
pub(super) fn retained_unit_start(candidates: &[(Message, usize)], idx: usize) -> usize {
    let result_ids = tool_result_ids(&candidates[idx].0);
    if result_ids.is_empty() {
        return idx;
    }
    candidates[..idx]
        .iter()
        .enumerate()
        .filter_map(|(i, (message, _))| {
            let MessageContent::Assistant { message, .. } = &message.content else {
                return None;
            };
            message
                .content
                .iter()
                .any(|block| {
                    matches!(block, ContentBlock::ToolUse { id, .. }
                    if result_ids.iter().any(|result| result == id))
                })
                .then_some(i)
        })
        .min()
        .unwrap_or(idx)
}

fn tool_use_ids(message: &Message) -> Vec<&str> {
    let MessageContent::Assistant { message, .. } = &message.content else {
        return Vec::new();
    };
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect()
}

fn tool_result_ids(message: &Message) -> Vec<&str> {
    let MessageContent::User { message, .. } = &message.content else {
        return Vec::new();
    };
    let Value::Array(blocks) = &message.content else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        .filter_map(|block| block.get("tool_use_id").and_then(Value::as_str))
        .collect()
}

/// Strip any retained `tool_result` whose `tool_use` is absent from the tail.
/// Returns the number of whole messages removed because nothing else remained.
pub(super) fn strip_orphan_tool_results(retained: &mut Vec<Message>) -> usize {
    let use_ids: HashSet<String> = retained
        .iter()
        .flat_map(tool_use_ids)
        .map(str::to_string)
        .collect();
    let before = retained.len();
    retained.retain_mut(|message| {
        let MessageContent::User { message, .. } = &mut message.content else {
            return true;
        };
        let Value::Array(blocks) = &mut message.content else {
            return true;
        };
        blocks.retain(|block| {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                return true;
            }
            block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .is_some_and(|id| use_ids.contains(id))
        });
        !blocks.is_empty()
    });
    before - retained.len()
}

/// Payload ceiling for the hard truncation below: anything larger becomes a
/// short marker naming the omitted byte count.
const HARD_PAYLOAD_CAP: usize = 256;

/// Hard-truncate tool payloads in place, keeping the pairing blocks and
/// their ids intact: oversized `tool_use` inputs and `tool_result` contents
/// become short markers. A message shrunk this way still pairs with its
/// counterpart, so the retained tail stays API-valid (#1184).
pub(super) fn replace_oversized_tool_payloads(message: &mut Message) {
    match &mut message.content {
        MessageContent::Assistant { message, .. } => {
            for block in &mut message.content {
                match block {
                    ContentBlock::Text { text } if text.len() > HARD_PAYLOAD_CAP => {
                        *text = super::truncate_text(text, HARD_PAYLOAD_CAP);
                    }
                    ContentBlock::Thinking {
                        thinking,
                        reasoning_details,
                        signature,
                    } => {
                        *thinking = super::truncate_text(thinking, HARD_PAYLOAD_CAP);
                        if reasoning_details
                            .as_ref()
                            .is_some_and(|v| super::serialized_len(v) > HARD_PAYLOAD_CAP)
                        {
                            *reasoning_details = None;
                        }
                        if signature
                            .as_ref()
                            .is_some_and(|s| s.len() > HARD_PAYLOAD_CAP)
                        {
                            *signature = None;
                        }
                    }
                    ContentBlock::ToolUse { input, .. } => {
                        let size = super::serialized_len(input);
                        if size > HARD_PAYLOAD_CAP {
                            *input = serde_json::json!({
                                "truncated_by_transcript_maintenance":
                                    format!("tool input omitted ({size} bytes)"),
                            });
                        }
                    }
                    ContentBlock::Image { source } if source.data.len() > HARD_PAYLOAD_CAP => {
                        *block = ContentBlock::Text {
                            text: format!(
                                "[image attachment omitted by maintenance: {} bytes]",
                                source.data.len()
                            ),
                        };
                    }
                    ContentBlock::Document { source } if source.data.len() > HARD_PAYLOAD_CAP => {
                        *block = ContentBlock::Text {
                            text: format!(
                                "[document attachment omitted by maintenance: {} bytes]",
                                source.data.len()
                            ),
                        };
                    }
                    _ => {}
                }
            }
        }
        MessageContent::User {
            message,
            tool_use_result,
            ..
        } => {
            if let Some(result) = tool_use_result {
                let size = super::serialized_len(&result.output);
                if size > HARD_PAYLOAD_CAP {
                    result.output = Value::String(format!(
                        "[tool output truncated by transcript maintenance: {size} bytes omitted]"
                    ));
                }
            }
            match &mut message.content {
                Value::String(text) if text.len() > HARD_PAYLOAD_CAP => {
                    *text = super::truncate_text(text, HARD_PAYLOAD_CAP);
                }
                Value::Array(blocks) => {
                    for block in blocks {
                        let Some(map) = block.as_object_mut() else {
                            continue;
                        };
                        let kind = map
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if kind == "tool_result" {
                            if let Some(content) = map.get_mut("content") {
                                let size = super::serialized_len(content);
                                if size > HARD_PAYLOAD_CAP {
                                    *content = Value::String(format!(
                                        "[tool result truncated by transcript maintenance: {size} bytes omitted]"
                                    ));
                                }
                            }
                        } else if super::serialized_len(block) > HARD_PAYLOAD_CAP {
                            *block = serde_json::json!({
                                "type": "text",
                                "text": format!(
                                    "[{kind} block truncated by transcript maintenance]"
                                ),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// If the retained tail still exceeds `available` (the newest tool unit is
/// always retained whole), hard-truncate the largest tool-payload messages
/// first — keeping their pairing blocks — until it fits or no payload is
/// left to truncate. Returns how many messages were truncated, so a rewrite
/// actually satisfies the bound instead of being reloaded every pass (#1184).
pub(super) fn bound_retained_unit(retained: &mut [Message], available: usize) -> usize {
    let mut sizes: Vec<usize> = retained.iter().map(super::serialized_len).collect();
    let mut total: usize = sizes.iter().sum();
    if total <= available {
        return 0;
    }
    let mut order: Vec<usize> = (0..retained.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(sizes[i]));
    let mut truncated = 0;
    for idx in order {
        if total <= available {
            break;
        }
        if !has_tool_payload(&retained[idx]) {
            continue;
        }
        let before = sizes[idx];
        replace_oversized_tool_payloads(&mut retained[idx]);
        let after = super::serialized_len(&retained[idx]);
        if after < before {
            sizes[idx] = after;
            total -= before - after;
            truncated += 1;
        }
    }
    truncated
}

/// A message carrying `tool_use`/`tool_result` blocks must keep those blocks
/// (and their ids): replacing one side with a marker would orphan or split its
/// pair. Oversized payloads are marker-truncated in place instead (see
/// `replace_oversized_tool_payloads`); whole-message replacement is the last
/// resort when even that cannot fit the cap.
pub(super) fn has_tool_payload(message: &Message) -> bool {
    match &message.content {
        MessageContent::Assistant { message, .. } => message
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolUse { .. })),
        MessageContent::User { .. } => !tool_result_ids(message).is_empty(),
        _ => false,
    }
}
