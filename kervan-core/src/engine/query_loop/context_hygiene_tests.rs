use super::*;
use crate::engine::query_engine::MicroCompactConfig;
use crate::models::message::{ApiAssistantMessage, ApiUserMessage, ContentBlock};

fn old_ts() -> String {
    (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339()
}

fn assistant_with_tool_use(id: &str, name: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: old_ts(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: name.to_string(),
                    input: serde_json::json!({}),
                }],
                stop_reason: None,
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

fn user_with_result(id: &str, content_len: usize) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: old_ts(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::Array(vec![serde_json::json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": "x".repeat(content_len),
                })]),
            },
            is_meta: false,
            tool_use_result: None,
        },
    }
}

fn result_content(msg: &Message) -> String {
    match &msg.content {
        MessageContent::User { message, .. } => match &message.content {
            Value::Array(arr) => arr[0]
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            _ => panic!("expected array content"),
        },
        _ => panic!("expected user message"),
    }
}

fn aggressive() -> MicroCompactConfig {
    MicroCompactConfig {
        min_age_secs: 0,
        min_chars: 10,
    }
}

fn pad_to_five(messages: &mut Vec<Message>) {
    while messages.len() < 5 {
        messages.push(Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: old_ts(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("filler".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        });
    }
}

#[test]
fn micro_compact_names_the_cleared_tool() {
    let mut messages = vec![
        user_with_result("tu_1", 100),
        assistant_with_tool_use("tu_1", "Bash"),
    ];
    pad_to_five(&mut messages);
    micro_compact(&mut messages, aggressive());
    let content = result_content(&messages[0]);
    assert!(
        content.starts_with("[Old tool result cleared — Bash output, "),
        "{}",
        content
    );
    assert!(content.ends_with("chars]"), "{}", content);
}

#[test]
fn micro_compact_unknown_tool_uses_generic_placeholder() {
    let mut messages = vec![user_with_result("tu_missing", 100)];
    pad_to_five(&mut messages);
    micro_compact(&mut messages, aggressive());
    let content = result_content(&messages[0]);
    // The reported size is the JSON-serialized form (string + quotes).
    let serialized_len = serde_json::json!("x".repeat(100)).to_string().len();
    assert_eq!(
        content,
        format!(
            "[Old tool result cleared — originally {} chars]",
            serialized_len
        )
    );
}

#[test]
fn micro_compact_respects_both_thresholds() {
    // Large but young → untouched.
    let mut messages = vec![user_with_result("tu_1", 100)];
    pad_to_five(&mut messages);
    micro_compact(
        &mut messages,
        MicroCompactConfig {
            min_age_secs: 86_400,
            min_chars: 10,
        },
    );
    assert_eq!(result_content(&messages[0]).len(), 100);

    // Old but small → untouched.
    let mut messages = vec![user_with_result("tu_1", 5)];
    pad_to_five(&mut messages);
    micro_compact(&mut messages, aggressive());
    assert_eq!(result_content(&messages[0]).len(), 5);
}

#[test]
fn micro_compact_never_touches_recent_messages() {
    let mut messages = vec![user_with_result("tu_1", 100)];
    pad_to_five(&mut messages);
    micro_compact(&mut messages, MicroCompactConfig::disabled());
    assert_eq!(result_content(&messages[0]).len(), 100);
}

#[test]
fn micro_compact_skips_last_four_messages() {
    let old = user_with_result("tu_1", 100);
    let mut messages = vec![
        assistant_with_tool_use("tu_1", "Bash"),
        old,
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: old_ts(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::Array(vec![serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": "tu_1",
                        "content": "x".repeat(100),
                    })]),
                },
                is_meta: false,
                tool_use_result: None,
            },
        },
    ];
    // len == 3 → start == 0 → wait, skip_recent=4 > len → start == 0,
    // everything is "recent" relative to the window cap. Add padding to
    // push the duplicate result outside the last four.
    pad_to_five(&mut messages);
    // Now len == 5, start == 1 → index 0 processed, index 2 (in last 4) not.
    micro_compact(&mut messages, aggressive());
    let content = result_content(&messages[2]);
    assert_eq!(content.len(), 100, "result inside last 4 must stay intact");
}

/// #324: Skill tool_results are exempt from micro-compaction — the
/// payload survives verbatim even when old and oversized.
#[test]
fn micro_compact_spares_skill_tool_results() {
    let mut messages = vec![
        user_with_result("tu_skill", 100),
        assistant_with_tool_use("tu_skill", "Skill"),
    ];
    pad_to_five(&mut messages);
    micro_compact(&mut messages, aggressive());
    assert_eq!(
        result_content(&messages[0]).len(),
        100,
        "Skill result must survive micro_compact (#324)"
    );
}

/// #324: the exemption is per-tool — in the same old window a Skill
/// result survives while a Bash result is still placeholdered.
#[test]
fn micro_compact_spares_skill_but_placeholders_other_tools() {
    let mut messages = vec![
        user_with_result("tu_s", 100),
        assistant_with_tool_use("tu_s", "Skill"),
        user_with_result("tu_b", 100),
        assistant_with_tool_use("tu_b", "Bash"),
    ];
    // Both results must sit before the last-4 window: pad to 9 so
    // start == 5 covers index 0 (tu_s) and index 2 (tu_b).
    pad_to_five(&mut messages);
    for _ in 0..4 {
        messages.push(Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: old_ts(),
            content: MessageContent::User {
                message: ApiUserMessage {
                    role: "user".to_string(),
                    content: Value::String("filler".to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        });
    }
    micro_compact(&mut messages, aggressive());
    assert_eq!(
        result_content(&messages[0]).len(),
        100,
        "Skill result untouched"
    );
    assert!(
        result_content(&messages[2]).starts_with("[Old tool result cleared — Bash output, "),
        "non-exempt tools still placeholdered"
    );
}

#[test]
fn strip_orphan_blocks_drops_emptied_user_messages() {
    let mut messages = vec![
        assistant_with_tool_use("tu_1", "Bash"),
        user_with_result("tu_orphan", 50),
    ];
    let (use_ids, result_ids) = collect_tool_ids(&messages);
    let orphans: std::collections::HashSet<String> =
        result_ids.difference(&use_ids).cloned().collect();
    assert_eq!(orphans.len(), 1);
    let removed = strip_orphan_tool_result_blocks(&mut messages, &orphans);
    assert_eq!(removed, 1);
    assert_eq!(messages.len(), 1, "emptied user message must be dropped");
}

#[test]
fn validate_strips_orphan_blocks_but_keeps_valid_and_text() {
    use crate::models::message::ApiUserMessage;
    let mixed_user = Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: old_ts(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".to_string(),
                content: Value::Array(vec![
                    serde_json::json!({"type": "text", "text": "the tool says:"}),
                    serde_json::json!({"type": "tool_result", "tool_use_id": "tu_1", "content": "valid"}),
                    serde_json::json!({"type": "tool_result", "tool_use_id": "tu_orphan", "content": "orphan"}),
                ]),
            },
            is_meta: false,
            tool_use_result: None,
        },
    };
    let messages = vec![assistant_with_tool_use("tu_1", "Bash"), mixed_user];
    let fixed = validate_and_fix_tool_messages(&messages);
    assert_eq!(fixed.len(), 2);
    match &fixed[1].content {
        MessageContent::User { message, .. } => match &message.content {
            Value::Array(arr) => {
                assert_eq!(arr.len(), 2, "orphan block must be stripped");
                assert_eq!(arr[0]["type"], "text");
                assert_eq!(arr[1]["tool_use_id"], "tu_1");
            }
            _ => panic!("expected array"),
        },
        _ => panic!("expected user message"),
    }
}

#[test]
fn budget_telemetry_fires_each_level_once_in_order() {
    // Nothing announced: only the first crossed threshold fires even if
    // usage jumps straight past 90%.
    assert_eq!(newly_crossed_budget_level(0, 0), None);
    assert_eq!(newly_crossed_budget_level(49, 0), None);
    assert_eq!(newly_crossed_budget_level(50, 0), Some(50));
    assert_eq!(newly_crossed_budget_level(95, 0), Some(50));

    // After 50% is announced, 75% is next; then 90%; then nothing new.
    assert_eq!(newly_crossed_budget_level(95, 1), Some(75));
    assert_eq!(newly_crossed_budget_level(95, 2), Some(90));
    assert_eq!(newly_crossed_budget_level(95, 3), None);
    // Once every level is announced, even a saturated percentage is quiet
    // (percent math uses saturating_mul, so it cannot overflow).
    assert_eq!(newly_crossed_budget_level(u64::MAX, 3), None);
}
