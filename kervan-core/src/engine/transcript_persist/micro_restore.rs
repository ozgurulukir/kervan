//! Restore payloads that `micro_compact` cleared in memory from the transcript
//! written before the clear, so a compaction rewrite does not bake in-memory
//! placeholders over the full tool results the transcript still holds.

use std::collections::HashMap;

use serde_json::Value;

use crate::engine::transcript::{TranscriptEntry, TranscriptEntryType};
use crate::models::message::{ContentBlock, Message, MessageContent};

const TOOL_RESULT_PREFIX: &str = "[Old tool result cleared — ";
const ASSISTANT_TEXT_PREFIX: &str = "[Old assistant message cleared — ";
const TOOL_INPUT_PREFIX: &str = "[Old tool input cleared — ";

pub(super) fn restore_micro_compacted(messages: &mut [Message], entries: &[TranscriptEntry]) {
    if entries.is_empty() {
        return;
    }
    let mut old_assistants: HashMap<String, Message> = HashMap::new();
    let mut tool_results: HashMap<String, Value> = HashMap::new();
    for entry in entries {
        match entry.entry_type {
            TranscriptEntryType::AssistantMessage => {
                if let Ok(message) = serde_json::from_value::<Message>(entry.data.clone()) {
                    old_assistants.insert(message.uuid.clone(), message);
                }
            }
            TranscriptEntryType::ToolResult => {
                let Some(id) = entry.data.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                let raw = entry.data.get("output").cloned().unwrap_or(Value::Null);
                let content = match raw {
                    Value::String(text) => Value::String(text),
                    Value::Null => Value::String(String::new()),
                    other => Value::String(serde_json::to_string(&other).unwrap_or_default()),
                };
                tool_results.insert(id.to_string(), content);
            }
            _ => {}
        }
    }
    for message in messages.iter_mut() {
        if assistant_has_placeholder(message) {
            if let Some(old) = old_assistants.get(&message.uuid) {
                message.content = old.content.clone();
            }
            continue;
        }
        let MessageContent::User { message, .. } = &mut message.content else {
            continue;
        };
        let Value::Array(blocks) = &mut message.content else {
            continue;
        };
        for block in blocks.iter_mut() {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let is_placeholder = block
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|text| text.starts_with(TOOL_RESULT_PREFIX));
            if !is_placeholder {
                continue;
            }
            let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(content) = tool_results.get(id) {
                block["content"] = content.clone();
            }
        }
    }
}

fn assistant_has_placeholder(message: &Message) -> bool {
    let MessageContent::Assistant { message, .. } = &message.content else {
        return false;
    };
    message.content.iter().any(|block| match block {
        ContentBlock::Text { text } => text.starts_with(ASSISTANT_TEXT_PREFIX),
        ContentBlock::ToolUse { input, .. } => input
            .get("_truncated")
            .and_then(Value::as_str)
            .is_some_and(|text| text.starts_with(TOOL_INPUT_PREFIX)),
        _ => false,
    })
}
