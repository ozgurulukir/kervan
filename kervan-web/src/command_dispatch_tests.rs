use crate::command_format::{
    format_clear, format_compact, format_export, format_git_commit, format_git_diff,
    format_git_status, format_home_switch, format_model_switch, format_shutdown,
};
use serde_json::json;

#[test]
fn formats_model_switch_without_raw_json_fence_or_emoji() {
    let payload = json!({
        "model": "hy4-flash",
        "session_id": "2099eb7c624d6a59-web",
        "switched": true
    });
    let text = format_model_switch(&payload, "fallback");
    assert_eq!(
        text,
        "Switched model to `hy4-flash` (session `2099eb7c624d6a59-web`)"
    );
    assert!(!text.contains("```"));
    assert!(!text.contains('✅'));
}

#[test]
fn formats_model_switch_without_session_id() {
    let payload = json!({ "model": "hy4-flash" });
    assert_eq!(
        format_model_switch(&payload, "fallback"),
        "Switched model to `hy4-flash`"
    );
}

#[test]
fn formats_model_switch_falls_back_when_model_missing_or_empty() {
    assert_eq!(
        format_model_switch(&json!({ "model": "" }), "requested-model"),
        "Switched model to `requested-model`"
    );
    assert_eq!(
        format_model_switch(&json!({}), "requested-model"),
        "Switched model to `requested-model`"
    );
}

#[test]
fn formats_home_switch_cleanly() {
    assert_eq!(
        format_home_switch(&json!({ "session_id": "home-1" })),
        "Switched to Home HQ (session `home-1`)"
    );
    assert_eq!(format_home_switch(&json!({})), "Switched to Home HQ");
}

#[test]
fn formats_compact_and_clear_summaries() {
    assert_eq!(
        format_compact(&json!({
            "tokens_before": 1200,
            "tokens_after": 300,
            "tokens_saved": 900
        })),
        "Compacted: 1200 \u{2192} 300 tokens (saved 900)"
    );
    assert_eq!(
        format_clear(&json!({ "cleared": true, "messages_removed": 1 })),
        "Session cleared (1 message removed)."
    );
    assert_eq!(
        format_clear(&json!({ "cleared": true, "messages_removed": 5 })),
        "Session cleared (5 messages removed)."
    );
}

#[test]
fn formats_git_status_diff_and_commit() {
    assert_eq!(
        format_git_status(&json!({
            "branch": "master",
            "has_changes": false,
            "staged_files": [],
            "modified_files": [],
            "untracked_files": []
        })),
        "Git `master`: working tree clean."
    );
    assert_eq!(
        format_git_status(&json!({
            "branch": null,
            "has_changes": true,
            "staged_files": ["a.rs"],
            "modified_files": ["b.rs", "c.rs"],
            "untracked_files": []
        })),
        "Git `detached HEAD`: 1 staged, 2 modified"
    );
    assert_eq!(
        format_git_diff(&json!({ "diff": "  \n" })),
        "No unstaged changes."
    );
    assert_eq!(
        format_git_diff(&json!({ "diff": "+line\n" })),
        "```diff\n+line\n```"
    );
    assert_eq!(
        format_git_diff(&json!({ "diff": "+```rust\n+fn f() {}\n+```" })),
        "````diff\n+```rust\n+fn f() {}\n+```\n````"
    );
    assert_eq!(
        format_git_commit(&json!({
            "hash": "abcdef1234567890",
            "message": "fix: clean reply\n\nmore detail"
        })),
        "Committed `abcdef12`: fix: clean reply"
    );
}

#[test]
fn formats_export_and_shutdown() {
    assert_eq!(
        format_export(&json!({
            "file_path": "/tmp/chat.md",
            "message_count": 4,
            "size_bytes": 512
        })),
        "Exported 4 messages (512 bytes) to `/tmp/chat.md`"
    );
    assert_eq!(format_shutdown(&json!("ok")), "Daemon shutdown requested.");
    assert_eq!(
        format_shutdown(&json!({ "ok": true })),
        "Daemon shutdown requested."
    );
    assert_eq!(
        format_shutdown(&json!({ "ok": false })),
        "Daemon shutdown refused."
    );
}
