use super::*;
use serde_json::json;

#[test]
fn test_user_text_turn_detection() {
    assert!(is_user_text_turn(&json!({
        "role": "user",
        "content": "fix the bug"
    })));
    assert!(is_user_text_turn(&json!({
        "role": "user",
        "content": [{"type": "text", "text": "fix the bug"}]
    })));
}

#[test]
fn test_summary_freshness_note_states() {
    // Unknown freshness (restored session) → no note.
    assert!(summary_freshness_note(None).is_none());
    // Recent summary → no note.
    assert!(summary_freshness_note(Some(5)).is_none());
    // Stale summary → note with the age spelled out.
    let note = summary_freshness_note(Some(25)).unwrap();
    assert!(note.contains("# Summary Freshness"));
    assert!(note.contains("25 messages ago"));
}

#[test]
fn test_tool_result_turn_is_not_a_user_turn() {
    assert!(!is_user_text_turn(&json!({
        "role": "user",
        "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "ok"}]
    })));
    assert!(!is_user_text_turn(&json!({
        "role": "user",
        "content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "ok"},
            {"type": "text", "text": "stray text"}
        ]
    })));
}

#[test]
fn test_assistant_role_is_not_a_user_turn() {
    assert!(!is_user_text_turn(&json!({
        "role": "assistant",
        "content": [{"type": "text", "text": "hi"}]
    })));
}
