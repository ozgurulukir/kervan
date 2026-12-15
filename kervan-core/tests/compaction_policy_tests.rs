//! Regression coverage for the unified compaction policy (#1166/#1169/#1170):
//! token-aware splitting, token-drop success semantics, cumulative reactive
//! compaction, and micro-compact defaults/assistant coverage.

use kervan_core::engine::compact::{
    exceeds_compact_threshold, micro_compact, reactive_compact, session_memory_compact,
    token_aware_compact_split,
};
use kervan_core::engine::query_engine::{estimate_tokens, MicroCompactConfig};
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent, SystemSubtype,
};
use serde_json::{json, Value};

fn now_ts() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn user(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: now_ts(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::String(text.to_string()),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn assistant_text(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: now_ts(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                stop_reason: Some("end_turn".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn assistant_tool_use(id: &str, name: &str, input: Value) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: now_ts(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: name.to_string(),
                    input,
                }],
                stop_reason: Some("tool_use".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn tool_result(tool_use_id: &str, content: Value) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: now_ts(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::Array(vec![json!({
                    "type": "tool_result",
                    "tool_use_id": tool_use_id,
                    "content": content,
                })]),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn tool_result_content(msg: &Message) -> &Value {
    let MessageContent::User { message, .. } = &msg.content else {
        panic!("expected user message");
    };
    let Value::Array(blocks) = &message.content else {
        panic!("expected array content");
    };
    blocks[0].get("content").expect("tool_result content")
}

fn contains_tool_use_id(msg: &Message, id: &str) -> bool {
    match &msg.content {
        MessageContent::Assistant { message, .. } => message
            .content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolUse { id: tool_id, .. } if tool_id == id)),
        MessageContent::User { message, .. } => {
            matches!(&message.content, Value::Array(blocks) if blocks.iter().any(|b| {
                b.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                    && b.get("tool_use_id").and_then(|v| v.as_str()) == Some(id)
            }))
        }
        _ => false,
    }
}

#[test]
fn token_aware_split_ignores_short_under_budget_history() {
    let messages = vec![user("hello"), assistant_text("hi")];
    assert_eq!(token_aware_compact_split(&messages, 10, false), 0);
}

#[test]
fn token_aware_split_shrinks_recent_window_for_giant_payload() {
    // Few messages, but >500k estimated tokens: over budget must summarize
    // the giant message even though the count is inside keep_recent.
    let mut messages = vec![user(&"x".repeat(2_100_000)), user("tail")];
    let tokens = estimate_tokens(&messages);
    assert!(tokens > 500_000, "tokens={tokens}");
    let over = exceeds_compact_threshold(tokens, 200_000, 0.7);
    assert!(over);
    let split = token_aware_compact_split(&messages, 10, over);
    assert_eq!(split, 1, "giant oldest message must move into the prefix");
    messages.remove(0);
    assert!(estimate_tokens(&messages) < tokens);
}

#[test]
fn token_aware_split_keeps_newest_giant_message_retained() {
    // Newest message alone exceeds the token cap: it must still be retained
    // (the split moves the older message into the prefix) instead of consuming
    // the entire history.
    let messages = vec![user("older"), user(&"x".repeat(2_100_000))];
    let split = token_aware_compact_split(&messages, 10, true);
    assert_eq!(split, 1, "only the older message may be summarized");
    assert!(split < messages.len());
    assert_eq!(messages.len() - split, 1, "newest message stays recent");
}

#[test]
fn token_aware_split_returns_zero_for_single_giant_message() {
    // A single over-cap message has no old prefix to summarize and must never
    // be summarized away into a boundary-only history.
    let messages = vec![user(&"x".repeat(2_100_000))];
    assert_eq!(token_aware_compact_split(&messages, 10, true), 0);
}

#[test]
fn token_aware_split_keeps_trailing_tool_pair_recent() {
    // The trailing tool_result alone exceeds the cap; its assistant tool_use
    // must be retained with it, never moved into the summarized prefix.
    let messages = vec![
        user("older"),
        assistant_tool_use("t1", "Bash", json!({})),
        tool_result("t1", json!("x".repeat(2_100_000))),
    ];
    let split = token_aware_compact_split(&messages, 10, true);
    assert_eq!(
        split, 1,
        "older user message summarized, tool pair retained"
    );
    assert!(contains_tool_use_id(&messages[split], "t1"));
    assert!(contains_tool_use_id(&messages[split + 1], "t1"));
}

#[test]
fn session_memory_compact_refuses_single_giant_message() {
    // Empty retained window must be refused: a lone giant message cannot be
    // replaced with just a [Session Memory] boundary.
    let mut messages = vec![user(&"x".repeat(2_100_000))];
    let before = messages[0].uuid.clone();
    assert!(!session_memory_compact(&mut messages, "summary"));
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].uuid, before);
}

#[test]
fn reactive_compact_drops_giant_oldest_turn_without_under_dropping() {
    let giant = "g".repeat(4000);
    let mut messages = vec![
        user(&giant),
        user("turn 1"),
        user("turn 2"),
        user("turn 3"),
        user("turn 4"),
    ];
    let before = estimate_tokens(&messages);
    // Target reduction is met by the giant oldest turn alone: dropping 1 turn
    // is enough even though average-turn sizing would have dropped 2.
    reactive_compact(&mut messages, Some(500));
    assert_eq!(messages.len(), 4, "only the giant oldest turn is dropped");
    assert!(estimate_tokens(&messages) < before);
    assert!(matches!(
        &messages[0].content,
        MessageContent::User { message, .. }
            if message.content == Value::String("turn 1".to_string())
    ));
}

#[test]
fn reactive_compact_drops_oldest_turns_until_cumulative_target() {
    let mut messages: Vec<Message> = (0..10)
        .map(|i| user(&format!("turn {i} padding payload")))
        .collect();
    let before = messages.len();
    let target = estimate_tokens(&messages[..2]) as usize;
    reactive_compact(&mut messages, Some(target));
    assert_eq!(messages.len(), before - 2);
}

#[test]
fn reactive_compact_caps_drops_at_half_turns_and_keeps_last_two() {
    let mut messages: Vec<Message> = (0..6).map(|i| user(&format!("turn {i}"))).collect();
    reactive_compact(&mut messages, Some(usize::MAX));
    assert_eq!(messages.len(), 3, "drops at most half the turns");
    assert!(matches!(
        &messages[0].content,
        MessageContent::User { message, .. }
            if message.content == Value::String("turn 3".to_string())
    ));
}

#[test]
fn session_memory_compact_requires_token_drop() {
    let mut messages: Vec<Message> = (0..11).map(|_| user("a")).collect();
    let uuids: Vec<String> = messages.iter().map(|m| m.uuid.clone()).collect();
    // Boundary overhead exceeds the single tiny dropped message, so no token
    // drop: report failure and leave history untouched.
    let long_summary = "summary ".repeat(50);
    assert!(!session_memory_compact(&mut messages, &long_summary));
    assert_eq!(
        messages.iter().map(|m| m.uuid.clone()).collect::<Vec<_>>(),
        uuids
    );
}

#[test]
fn micro_compact_default_clears_large_same_session_tool_result() {
    let mut messages = vec![
        assistant_tool_use("tu_big", "Bash", json!({})),
        tool_result("tu_big", json!("x".repeat(9_000))),
        user("recent 1"),
        user("recent 2"),
        user("recent 3"),
        user("recent 4"),
    ];
    let stats = micro_compact(&mut messages, MicroCompactConfig::default());
    assert!(stats.changed());
    assert_eq!(stats.cleared, 1);
    assert!(stats.chars_freed > 8_000);
    let content = tool_result_content(&messages[1])
        .as_str()
        .expect("placeholder is a string");
    assert!(
        content.starts_with("[Old tool result cleared — Bash output, "),
        "{content}"
    );
}

#[test]
fn micro_compact_clears_large_assistant_text_and_tool_input() {
    let mut messages = vec![
        assistant_tool_use("tu_big", "Bash", json!({"script": "y".repeat(9_000)})),
        assistant_text(&"z".repeat(9_000)),
        user("recent 1"),
        user("recent 2"),
        user("recent 3"),
        user("recent 4"),
    ];
    let stats = micro_compact(&mut messages, MicroCompactConfig::default());
    assert_eq!(stats.cleared, 2);
    match &messages[0].content {
        MessageContent::Assistant { message, .. } => match &message.content[0] {
            ContentBlock::ToolUse { input, .. } => {
                let serialized = input.to_string();
                assert!(
                    serialized.contains("Old tool input cleared"),
                    "{serialized}"
                );
                assert!(input.is_object(), "tool_use input must stay an object");
            }
            other => panic!("unexpected block: {other:?}"),
        },
        _ => panic!("expected assistant"),
    }
    match &messages[1].content {
        MessageContent::Assistant { message, .. } => match &message.content[0] {
            ContentBlock::Text { text } => {
                assert!(
                    text.starts_with("[Old assistant message cleared — "),
                    "{text}"
                );
            }
            other => panic!("unexpected block: {other:?}"),
        },
        _ => panic!("expected assistant"),
    }
}

#[test]
fn micro_compact_preserves_skill_payloads_and_messages() {
    let mut messages = vec![
        assistant_tool_use("tu_skill", "Skill", json!({"content": "s".repeat(9_000)})),
        tool_result("tu_skill", json!("i".repeat(9_000))),
        user("recent 1"),
        user("recent 2"),
        user("recent 3"),
        user("recent 4"),
    ];
    let stats = micro_compact(&mut messages, MicroCompactConfig::default());
    assert_eq!(stats.cleared, 0);
    let raw = serde_json::to_value(&messages[0].content)
        .unwrap()
        .to_string();
    assert!(raw.contains(&"s".repeat(9_000)), "Skill input preserved");
    let content = tool_result_content(&messages[1]);
    assert!(content.as_str().unwrap().contains(&"i".repeat(9_000)));
}

#[test]
fn micro_compact_preserves_skill_assistant_text() {
    let mut messages = vec![
        assistant_tool_use_with_text("Skill", &"t".repeat(9_000)),
        tool_result("tu_skill", json!("ok")),
        user("recent 1"),
        user("recent 2"),
        user("recent 3"),
        user("recent 4"),
    ];
    let stats = micro_compact(&mut messages, MicroCompactConfig::default());
    assert_eq!(stats.cleared, 0);
    match &messages[0].content {
        MessageContent::Assistant { message, .. } => match &message.content[0] {
            ContentBlock::Text { text } => assert_eq!(text.len(), 9_000),
            other => panic!("unexpected block: {other:?}"),
        },
        _ => panic!("expected assistant"),
    }
}

fn assistant_tool_use_with_text(tool: &str, text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: now_ts(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![
                    ContentBlock::Text {
                        text: text.to_string(),
                    },
                    ContentBlock::ToolUse {
                        id: "tu_skill".to_string(),
                        name: tool.to_string(),
                        input: json!({}),
                    },
                ],
                stop_reason: Some("tool_use".to_string()),
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

#[test]
fn adjust_compact_split_shape_is_preserved_by_tail_path_helper() {
    // Sanity: System message between tool_use and tool_result doesn't orphan.
    let messages = vec![
        user("run"),
        assistant_tool_use("t1", "Bash", json!({})),
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: now_ts(),
            content: MessageContent::System {
                subtype: SystemSubtype::CompactBoundary,
                content: "note".to_string(),
            },
        },
        tool_result("t1", json!("ok")),
        user("after"),
    ];
    let split = token_aware_compact_split(&messages, 2, false);
    let retained = &messages[split..];
    assert!(
        !retained.iter().any(|m| contains_tool_use_id(m, "t1")),
        "pair must stay on the same side (split={split})"
    );
}
