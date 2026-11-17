use serde_json::Value;

use crate::engine::tool_loop::extract_tool_result_ids;
use crate::models::message::{ContentBlock, Message, MessageContent};

/// Global scan of a message history: all `tool_use` ids carried by assistant
/// messages and all `tool_result` ids carried by user messages. The single
/// source of "what pairs with what" for both the persisted-history cleanup
/// and the wire-shaping pass.
pub fn collect_tool_ids(
    messages: &[Message],
) -> (
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
) {
    let mut tool_use_ids = std::collections::HashSet::new();
    let mut tool_result_ids = std::collections::HashSet::new();
    for msg in messages.iter() {
        match &msg.content {
            MessageContent::Assistant { message, .. } => {
                for block in &message.content {
                    if let ContentBlock::ToolUse { id, .. } = block {
                        tool_use_ids.insert(id.clone());
                    }
                }
            }
            MessageContent::User { message, .. } => {
                for id in extract_tool_result_ids(message) {
                    tool_result_ids.insert(id);
                }
            }
            _ => {}
        }
    }
    (tool_use_ids, tool_result_ids)
}

/// The single "keep this block?" rule for orphan stripping: non-tool_result
/// blocks are always kept; a `tool_result` is kept only when its id is NOT
/// orphaned. Shared by the persisted-history cleanup (Pass 0) and the
/// wire-shaping pass so the two can never disagree on what an orphan is.
pub fn is_retained_block(block: &Value, orphans: &std::collections::HashSet<String>) -> bool {
    block.get("type").and_then(|v| v.as_str()) != Some("tool_result")
        || block
            .get("tool_use_id")
            .and_then(|v| v.as_str())
            .is_none_or(|id| !orphans.contains(id))
}

/// Remove `tool_result` blocks whose `tool_use_id` is in `orphans` from every
/// user message, and drop user messages whose content array becomes empty.
/// Returns the number of blocks removed. Mutates in place.
pub fn strip_orphan_tool_result_blocks(
    messages: &mut Vec<Message>,
    orphans: &std::collections::HashSet<String>,
) -> usize {
    let mut removed = 0usize;
    let mut i = 0;
    while i < messages.len() {
        let mut emptied = false;
        if let MessageContent::User { message, .. } = &mut messages[i].content {
            if let Value::Array(arr) = &mut message.content {
                let before = arr.len();
                arr.retain(|block| is_retained_block(block, orphans));
                removed += before - arr.len();
                emptied = arr.is_empty();
            }
        }
        if emptied {
            messages.remove(i);
        } else {
            i += 1;
        }
    }
    removed
}

/// Validate and fix tool_use/tool_result pairing in messages before API call.
/// This ensures we never send malformed messages to the API.
///
/// Only the offending `tool_use` blocks are stripped from an assistant
/// message — its text/thinking and its correctly paired calls survive. The
/// dangling-result set is then recomputed from the surviving `tool_use` ids so
/// results whose call was stripped are removed too (issue #439).
pub fn validate_and_fix_tool_messages(messages: &[Message]) -> Vec<Message> {
    let (tool_use_ids, tool_result_ids) = collect_tool_ids(messages);
    let orphaned_tool_uses: std::collections::HashSet<String> =
        tool_use_ids.difference(&tool_result_ids).cloned().collect();

    // Pass 1: strip orphaned tool_use blocks, remembering which calls survive.
    let mut surviving_tool_uses: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut staged: Vec<Message> = Vec::with_capacity(messages.len());
    for msg in messages {
        match &msg.content {
            MessageContent::Assistant { .. } => {
                let mut fixed = msg.clone();
                if let MessageContent::Assistant { message, .. } = &mut fixed.content {
                    message.content.retain(|block| {
                        if let ContentBlock::ToolUse { id, .. } = block {
                            if orphaned_tool_uses.contains(id) {
                                return false;
                            }
                            surviving_tool_uses.insert(id.clone());
                        }
                        true
                    });
                }
                // Drop the message only when stripping left it empty.
                let empty = matches!(
                    &fixed.content,
                    MessageContent::Assistant { message, .. } if message.content.is_empty()
                );
                if !empty {
                    staged.push(fixed);
                }
            }
            _ => staged.push(msg.clone()),
        }
    }

    // Pass 2: recompute dangling results from the surviving calls, then strip
    // them. A result whose tool_use was removed must not reach the wire.
    let dangling_results: std::collections::HashSet<String> = tool_result_ids
        .iter()
        .filter(|id| !surviving_tool_uses.contains(*id))
        .cloned()
        .collect();

    let mut result: Vec<Message> = Vec::with_capacity(staged.len());
    for msg in staged {
        match &msg.content {
            MessageContent::User { message, .. }
                if !extract_tool_result_ids(message).is_empty() =>
            {
                let has_retained = match &message.content {
                    Value::Array(arr) => {
                        arr.iter().any(|b| is_retained_block(b, &dangling_results))
                    }
                    _ => true,
                };
                if has_retained {
                    let mut fixed = msg;
                    if let MessageContent::User { message, .. } = &mut fixed.content {
                        if let Value::Array(arr) = &mut message.content {
                            arr.retain(|b| is_retained_block(b, &dangling_results));
                        }
                    }
                    result.push(fixed);
                }
                // Otherwise the user message held only dangling results: drop it.
            }
            _ => result.push(msg),
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression (issue #409 defect 1): system messages (CompactBoundary)
    /// used to be stripped by the wire-shaping pass, discarding the
    /// compaction summary before the request was ever built.
    #[test]
    fn validate_keeps_system_messages_in_place() {
        let boundary = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::System {
                subtype: crate::models::message::SystemSubtype::CompactBoundary,
                content: "summary of the earlier conversation".to_string(),
            },
        };
        let user = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: crate::models::message::ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::Value::String("continue".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };

        let fixed = validate_and_fix_tool_messages(&[boundary, user]);

        assert_eq!(fixed.len(), 2, "system message must be kept");
        assert!(matches!(
            &fixed[0].content,
            MessageContent::System {
                subtype: crate::models::message::SystemSubtype::CompactBoundary,
                ..
            }
        ));
    }

    /// Regression (issue #439): one orphaned tool_use must not cost the whole
    /// assistant message. Text, thinking and the two paired calls survive, and
    /// the third result (whose call was orphaned) is stripped so no dangling
    /// result reaches the wire.
    #[test]
    fn partial_orphan_preserves_text_and_paired_calls() {
        use crate::models::message::{ApiAssistantMessage, ContentBlock};

        let assistant = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![
                        ContentBlock::Text {
                            text: "working".to_string(),
                        },
                        ContentBlock::ToolUse {
                            id: "a".into(),
                            name: "read".into(),
                            input: serde_json::json!({}),
                        },
                        ContentBlock::ToolUse {
                            id: "b".into(),
                            name: "read".into(),
                            input: serde_json::json!({}),
                        },
                        ContentBlock::ToolUse {
                            id: "c".into(),
                            name: "read".into(),
                            input: serde_json::json!({}),
                        },
                    ],
                    stop_reason: Some("tool_use".to_string()),
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        };
        let results = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: crate::models::message::ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::Value::Array(vec![
                        serde_json::json!({"type": "tool_result", "tool_use_id": "a", "content": "A"}),
                        serde_json::json!({"type": "tool_result", "tool_use_id": "b", "content": "B"}),
                        serde_json::json!({"type": "tool_result", "tool_use_id": "X", "content": "X"}),
                    ]),
                },
                is_meta: false,
                tool_use_result: None,
            },
        };

        let fixed = validate_and_fix_tool_messages(&[assistant, results]);
        assert_eq!(
            fixed.len(),
            2,
            "assistant message must survive partial orphaning"
        );

        let MessageContent::Assistant { message, .. } = &fixed[0].content else {
            panic!("expected assistant message");
        };
        let ids: Vec<&str> = message
            .content
            .iter()
            .filter_map(|b| {
                if let ContentBlock::ToolUse { id, .. } = b {
                    Some(id.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            ids,
            vec!["a", "b"],
            "only the orphaned call should be stripped"
        );
        assert!(
            message
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Text { .. })),
            "text lost"
        );

        let MessageContent::User { message, .. } = &fixed[1].content else {
            panic!("expected user message");
        };
        let result_ids = extract_tool_result_ids(message);
        assert_eq!(
            result_ids,
            vec!["a", "b"],
            "dangling result X must be stripped"
        );
    }

    /// An assistant message consisting solely of an orphaned call becomes
    /// empty and must be dropped.
    #[test]
    fn empty_after_strip_is_dropped() {
        use crate::models::message::{ApiAssistantMessage, ContentBlock};
        let assistant = Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::ToolUse {
                        id: "solo".into(),
                        name: "read".into(),
                        input: serde_json::json!({}),
                    }],
                    stop_reason: Some("tool_use".to_string()),
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        };
        assert!(validate_and_fix_tool_messages(&[assistant]).is_empty());
    }
}
