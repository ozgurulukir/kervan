//! Direct coverage for the pure helpers behind session-close cleanup (#605).
//! The full `lc_session_close` orchestration needs injected path seams across
//! four dependencies; these helpers are the behaviour-bearing, I/O-free part.

use kervan_core::ipc::lifecycle_close::{build_heuristic_session_summary, count_session_activity};
use kervan_core::models::message::{
    ApiAssistantMessage, ApiUserMessage, ContentBlock, Message, MessageContent,
};
use serde_json::json;

fn user_msg(text: &str, is_meta: bool) -> Message {
    Message {
        uuid: "u".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
        content: MessageContent::User {
            message: ApiUserMessage {
                role: "user".into(),
                content: json!(text),
            },
            is_meta,
            tool_use_result: None,
        },
    }
}

fn assistant_msg(tools: &[&str]) -> Message {
    Message {
        uuid: "a".into(),
        timestamp: "2026-01-01T00:00:01Z".into(),
        content: MessageContent::Assistant {
            message: ApiAssistantMessage {
                role: "assistant".into(),
                content: tools
                    .iter()
                    .map(|name| ContentBlock::ToolUse {
                        id: "t".into(),
                        name: (*name).into(),
                        input: json!({}),
                    })
                    .collect(),
                stop_reason: None,
                usage: None,
            },
            cost_usd: 0.0,
            duration_ms: 0,
        },
    }
}

#[test]
fn heuristic_summary_uses_first_lines_and_reports_stats() {
    let messages = vec![
        user_msg("first task\nextra detail", false),
        user_msg("second task", false),
        assistant_msg(&[]),
    ];
    let summary = build_heuristic_session_summary(&messages, 42, 0.01234);

    assert!(summary.starts_with("# Session Summary\n"));
    assert!(summary.contains("## Tasks Discussed\n1. first task\n2. second task"));
    assert!(!summary.contains("extra detail"));
    assert!(summary.contains("- Messages: 3\n- Duration: 42s\n- Cost: $0.0123"));
}

#[test]
fn heuristic_summary_skips_empty_and_overlong_first_lines() {
    let long_line = "x".repeat(200);
    let messages = vec![
        user_msg("\nleading blank", false),
        user_msg(&long_line, false),
        user_msg("kept", false),
    ];
    let summary = build_heuristic_session_summary(&messages, 0, 0.0);

    assert!(summary.contains("## Tasks Discussed\n1. kept"));
    assert!(!summary.contains("2. "), "only one valid task line");
    assert!(!summary.contains("leading blank"));
    assert!(!summary.contains(&long_line));
}

#[test]
fn heuristic_summary_caps_task_descriptions_at_twenty() {
    let messages: Vec<Message> = (1..=25)
        .map(|i| user_msg(&format!("task {i}"), false))
        .collect();
    let summary = build_heuristic_session_summary(&messages, 0, 0.0);

    assert!(summary.contains("20. task 20"));
    assert!(!summary.contains("21. task 21"));
}

#[test]
fn count_session_activity_excludes_meta_turns_and_counts_tools() {
    let messages = vec![
        user_msg("real turn", false),
        user_msg("[meta]", true),
        assistant_msg(&["Read", "Bash", "Read"]),
        assistant_msg(&[]),
    ];
    let (turns, tools, total) = count_session_activity(&messages);

    assert_eq!(turns, 1);
    assert_eq!(tools.get("Read"), Some(&2));
    assert_eq!(tools.get("Bash"), Some(&1));
    assert_eq!(total, 3);
}

#[test]
fn count_session_activity_handles_empty_input() {
    let (turns, tools, total) = count_session_activity(&[]);
    assert_eq!((turns, total), (0, 0));
    assert!(tools.is_empty());
}
