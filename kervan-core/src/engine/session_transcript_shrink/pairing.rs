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

/// A message carrying `tool_use`/`tool_result` blocks must keep those blocks
/// (and their ids): replacing one side with a marker would orphan or split its
/// pair. If shrinking payloads still leaves it over the per-message cap, it is
/// kept intact instead.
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
