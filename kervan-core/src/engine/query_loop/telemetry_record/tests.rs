//! Tests for turn recording, tool-health persistence, and shell-usage derivation.

use super::*;
use crate::engine::security::SHAPE_PIPE;
use crate::engine::tool_health::ToolHealthTracker;
use crate::tools::executor::ToolUseRequest;
use tempfile::tempdir;

fn shell_use(name: &str, command: &str) -> ToolUseRequest {
    ToolUseRequest {
        id: "tu".into(),
        name: name.into(),
        input: serde_json::json!({ "command": command }),
    }
}

#[test]
fn terminal_and_turn_recorders_cover_all_outcomes_and_tool_health() {
    let dir = tempdir().unwrap();
    let collector = Arc::new(TelemetryCollector::with_path(&dir.path().join("t.db")).unwrap());
    let health = ToolHealthTracker::new();
    health.record_failure_with_kind("Bash", "timed out", true);

    record_turn_blocking(
        Arc::clone(&collector),
        health.export_records(),
        "claude-sonnet".into(),
        Some("s1".into()),
        120,
        100,
        40,
        TurnOutcome::Completed,
        None,
        vec![ToolCallRecord {
            tool_name: "Bash".into(),
            duration_ms: 80,
            success: false,
            permission_decision: "allow".into(),
            timed_out: true,
        }],
    );
    for outcome in [
        TrajectoryOutcome::Completed {
            final_text_preview: "ok".into(),
        },
        TrajectoryOutcome::Aborted,
        TrajectoryOutcome::MaxTurns,
        TrajectoryOutcome::Error {
            code: "budget_exceeded".into(),
            message: "cap".into(),
        },
        TrajectoryOutcome::Error {
            code: "provider_error".into(),
            message: "502".into(),
        },
    ] {
        let Some((turn_outcome, fixed_code)) = map_terminal_outcome(&outcome) else {
            continue;
        };
        let err_code = match &outcome {
            TrajectoryOutcome::Error { code, .. } => code.clone(),
            _ => fixed_code.to_string(),
        };
        record_turn_blocking(
            Arc::clone(&collector),
            health.export_records(),
            "claude-sonnet".into(),
            Some("s1".into()),
            50,
            0,
            0,
            turn_outcome,
            Some(err_code),
            Vec::new(),
        );
    }

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 5);
    assert_eq!(stats.failed_turns, 1);
    assert_eq!(stats.aborted_turns, 1);
    let page = collector.query_events(Some(10), None, None).unwrap();
    let codes: Vec<Option<&str>> = page
        .events
        .iter()
        .map(|e| e.error_code.as_deref())
        .collect();
    assert!(codes.contains(&Some("aborted")));
    assert!(codes.contains(&Some("max_turns")));
    assert!(codes.contains(&Some("budget_exceeded")));
    assert!(codes.contains(&Some("provider_error")));
    assert_eq!(collector.load_tool_health().unwrap().len(), 1);
}

#[test]
fn tool_failure_reason_scrubs_secret_spanning_truncation_boundary() {
    let padding = "x".repeat(170);
    let payload = serde_json::json!({
        "error": format!("{padding} sk-abcdefghijklmnopqrstuvwxyz012345 tail")
    });
    let reason = format_tool_failure_reason(&payload);
    assert!(
        !reason.contains("sk-abcdefgh"),
        "partial secret across 200-char cap must be redacted first: {reason}"
    );
    assert!(reason.contains("[REDACTED_SECRET]"));
}

#[test]
fn shell_usage_entries_ignore_non_shell_tools() {
    let uses = [ToolUseRequest {
        id: "tu".into(),
        name: "FileRead".into(),
        input: serde_json::json!({ "path": "x" }),
    }];
    assert!(collect_shell_usage_entries(&uses).is_empty());
}

#[test]
fn shell_usage_alias_shares_rows() {
    let entries = collect_shell_usage_entries(&[
        shell_use("Bash", "git status"),
        shell_use("sh", "git status"),
    ]);
    assert_eq!(entries.len(), 2);
    assert!(
        entries.iter().all(|(p, _)| p == "git"),
        "Bash/sh aliases normalize to the same program: {entries:?}"
    );

    // The two alias invocations must collapse into a single persisted row.
    let dir = tempdir().unwrap();
    let collector = TelemetryCollector::with_path(&dir.path().join("t.db")).unwrap();
    collector.save_shell_usage(&entries).unwrap();
    let rows = collector.load_shell_usage(100).unwrap();
    assert_eq!(rows.len(), 1, "both aliases share one (git, mask) row");
    assert_eq!(rows[0].program, "git");
    assert_eq!(rows[0].invocations, 2);
}

#[test]
fn shell_usage_hook_acceptance_git_pipe_head() {
    let entries = collect_shell_usage_entries(&[shell_use("Shell", "git status | head")]);
    let names: Vec<&str> = entries.iter().map(|(p, _)| p.as_str()).collect();
    assert!(names.contains(&"git") && names.contains(&"head"));
    assert!(entries.iter().any(|(_, m)| m & SHAPE_PIPE != 0));
}

#[test]
fn shell_usage_counts_attempts_even_if_denied() {
    // Pure helper: entries derive from the input list alone, so a denied or
    // failed invocation still contributes (attempt semantics).
    let entries = collect_shell_usage_entries(&[shell_use("Shell", "ls")]);
    assert_eq!(entries, vec![("ls".to_string(), 0)]);
}
