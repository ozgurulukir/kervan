//! Direct coverage for the pure compaction strategies in
//! `engine/compact/strategies.rs`. These were previously exercised only via a
//! hand-written replica in `pbt_compact.rs` (issue #605).

use kervan_core::engine::compact::{
    adaptive_keep_recent, adjust_compact_split, micro_compact, reactive_compact,
    record_compact_feedback, session_memory_compact, tail_chars,
};
use kervan_core::engine::query_engine::{AdaptiveCompactTracker, MicroCompactConfig};
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent, SystemSubtype,
};
use serde_json::{json, Value};

fn user(text: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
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

fn assistant_tool_use(id: &str, name: &str) -> Message {
    Message {
        uuid: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".to_string(),
                content: vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: name.to_string(),
                    input: json!({}),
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
        timestamp: chrono::Utc::now().to_rfc3339(),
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
            // Real tool-result messages carry the payload in `message.content`;
            // `tool_use_result` is None (see query_loop.rs).
            tool_use_result: None,
        },
    }
}

fn is_compact_boundary(msg: &Message) -> bool {
    matches!(
        &msg.content,
        MessageContent::System {
            subtype: SystemSubtype::CompactBoundary,
            ..
        }
    )
}

fn user_text(msg: &Message) -> &str {
    match &msg.content {
        MessageContent::User { message, .. } => message.content.as_str().unwrap_or(""),
        _ => "",
    }
}

#[test]
fn tail_chars_returns_short_text_unchanged() {
    assert_eq!(tail_chars("hello", 10), "hello");
}

#[test]
fn tail_chars_keeps_the_suffix_and_marks_omission() {
    let out = tail_chars("abcdefghij", 4);
    assert!(out.starts_with("[...earlier conversation omitted...]\n"));
    assert!(out.ends_with("ghij"));
}

#[test]
fn tail_chars_cuts_on_utf8_boundary() {
    // "é" is two bytes; a byte-counted cut would land inside é3, so the
    // implementation must advance to the next boundary and keep only é4.
    let out = tail_chars("aéééé", 3);
    assert_eq!(out, "[...earlier conversation omitted...]\né");
}

#[test]
fn adjust_compact_split_leaves_split_without_tool_use() {
    let messages = vec![user("a"), user("b"), user("c"), user("d")];
    assert_eq!(adjust_compact_split(&messages, 2), 2);
}

#[test]
fn adjust_compact_split_includes_all_tool_results() {
    let messages = vec![
        user("before"),
        assistant_tool_use("t1", "Bash"),
        tool_result("t1", json!("done")),
        user("after"),
    ];
    // Split right after the assistant tool_use → extend past the result.
    assert_eq!(adjust_compact_split(&messages, 2), 3);
}

#[test]
fn adjust_compact_split_moves_assistant_when_result_missing() {
    let messages = vec![
        user("before"),
        assistant_tool_use("t1", "Bash"),
        user("after"),
    ];
    // No matching result in the old window → keep assistant+result recent.
    assert_eq!(adjust_compact_split(&messages, 2), 1);
}

#[test]
fn session_memory_compact_refuses_empty_or_short_history() {
    let mut messages = vec![user("a"), user("b")];
    assert!(!session_memory_compact(&mut messages, ""));
    assert!(!session_memory_compact(&mut messages, "summary"));
    assert_eq!(messages.len(), 2);
}

#[test]
fn session_memory_compact_keeps_last_ten_behind_boundary() {
    let mut messages: Vec<Message> = (0..15).map(|i| user(&format!("m{i}"))).collect();
    assert!(session_memory_compact(&mut messages, "the summary"));
    assert_eq!(messages.len(), 11);
    assert!(is_compact_boundary(&messages[0]));
    assert_eq!(user_text(&messages[1]), "m5"); // first of the kept 10
    assert_eq!(user_text(&messages[10]), "m14"); // last
}

#[test]
fn reactive_compact_leaves_short_history_untouched() {
    let mut messages = vec![user("a"), user("b"), user("c")];
    reactive_compact(&mut messages, None);
    assert_eq!(messages.len(), 3);
}

#[test]
fn reactive_compact_drops_oldest_turns() {
    let mut messages: Vec<Message> = (0..20).map(|i| user(&format!("turn {i}"))).collect();
    let before = messages.len();
    reactive_compact(&mut messages, None);
    assert!(messages.len() < before, "oldest turns must be dropped");
}

#[test]
fn micro_compact_clears_large_old_tool_result() {
    let mut messages = vec![
        assistant_tool_use("t1", "Bash"),
        tool_result("t1", json!("x".repeat(200))),
        user("recent 1"),
        user("recent 2"),
        user("recent 3"),
        user("recent 4"),
    ];
    let cfg = MicroCompactConfig {
        min_age_secs: 0,
        min_chars: 10,
    };
    micro_compact(&mut messages, cfg);
    let cleared = serde_json::to_value(&messages[1].content)
        .unwrap()
        .to_string();
    assert!(cleared.contains("Old tool result cleared"), "{cleared}");
    assert!(!cleared.contains(&"x".repeat(200)));
}

#[test]
fn micro_compact_clears_old_but_skips_recent_messages() {
    let mut messages = vec![
        assistant_tool_use("old", "Bash"),
        tool_result("old", json!("o".repeat(200))),
        user("filler 1"),
        user("filler 2"),
        user("filler 3"),
        assistant_tool_use("recent", "Bash"),
        tool_result("recent", json!("r".repeat(200))),
    ];
    // The old pair sits outside the last-4 window; the recent result is inside
    // it, so only the old payload may be cleared.
    let cfg = MicroCompactConfig {
        min_age_secs: 0,
        min_chars: 10,
    };
    micro_compact(&mut messages, cfg);
    let old_raw = serde_json::to_value(&messages[1].content)
        .unwrap()
        .to_string();
    let recent_raw = serde_json::to_value(&messages[6].content)
        .unwrap()
        .to_string();
    assert!(
        old_raw.contains("Old tool result cleared"),
        "old payload must be compacted: {old_raw}"
    );
    assert!(!old_raw.contains(&"o".repeat(200)));
    assert!(
        recent_raw.contains(&"r".repeat(200)),
        "recent payload must be preserved: {recent_raw}"
    );
}

#[test]
fn micro_compact_exempts_skill_tool_results() {
    let mut messages = vec![
        assistant_tool_use("s1", "Skill"),
        tool_result("s1", json!("load-bearing skill instructions".repeat(5))),
        user("recent 1"),
        user("recent 2"),
        user("recent 3"),
        user("recent 4"),
    ];
    let cfg = MicroCompactConfig {
        min_age_secs: 0,
        min_chars: 10,
    };
    micro_compact(&mut messages, cfg);
    let raw = serde_json::to_value(&messages[1].content)
        .unwrap()
        .to_string();
    assert!(
        raw.contains("load-bearing skill instructions"),
        "Skill payloads must keep their instructions (#324)"
    );
    assert!(!raw.contains("Old tool result cleared"));
}

#[test]
fn adaptive_keep_recent_is_clamped_and_feedback_recorded() {
    let tracker = AdaptiveCompactTracker::new();
    assert_eq!(adaptive_keep_recent(&tracker), 10);

    let mut tracker = AdaptiveCompactTracker::new();
    record_compact_feedback(&mut tracker, &[user("a")], 100);
    assert_eq!(tracker.compact_count, 1);
    // 100 → ~1 token is a high compression ratio with zero loss, so the
    // tracker trims keep_recent from its default 10 to 9.
    assert_eq!(adaptive_keep_recent(&tracker), 9);
}
