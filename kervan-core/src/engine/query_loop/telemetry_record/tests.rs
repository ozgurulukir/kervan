//! Tests for turn recording, tool-health persistence, and shell-usage derivation.

use super::super::telemetry_terminal::{derive_turn_origin, map_terminal_outcome};
use super::*;
use crate::engine::evolution::TrajectoryOutcome;
use crate::engine::security::shell_usage_of;
use crate::engine::security::SHAPE_PIPE;
use crate::engine::telemetry::types::TurnMetrics;
use crate::engine::tool_health::ToolHealthTracker;
use crate::tools::execution_result::ToolExecutionKind;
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
            kind: ToolExecutionKind::Normal,
        }],
        None,
        None,
        TurnMetrics::default(),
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
            None,
            None,
            TurnMetrics::default(),
        );
    }

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 5);
    assert_eq!(stats.failed_turns, 1);
    assert_eq!(stats.aborted_turns, 1);
    assert_eq!(
        map_terminal_outcome(&TrajectoryOutcome::Aborted),
        Some((TurnOutcome::Aborted, "aborted")),
        "an aborted turn must be attributed to aborted_turns, not failed_turns"
    );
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
    assert!(collect_shell_usage_entries(&uses, None).is_empty());
}

#[test]
fn shell_usage_alias_shares_rows() {
    let entries = collect_shell_usage_entries(
        &[
            shell_use("Bash", "git status"),
            shell_use("sh", "git status"),
        ],
        None,
    );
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
    let entries = collect_shell_usage_entries(&[shell_use("Shell", "git status | head")], None);
    let names: Vec<&str> = entries.iter().map(|(p, _)| p.as_str()).collect();
    assert!(names.contains(&"git") && names.contains(&"head"));
    assert!(entries.iter().any(|(_, m)| m & SHAPE_PIPE != 0));
}

#[test]
fn shell_usage_counts_attempts_even_if_denied() {
    // Pure helper: entries derive from the input list alone, so a denied or
    // failed invocation still contributes (attempt semantics).
    let entries = collect_shell_usage_entries(&[shell_use("Shell", "ls")], None);
    assert_eq!(entries, vec![("ls".to_string(), 0)]);
}

#[test]
fn shell_usage_heredoc_body_never_becomes_a_program() {
    // A body line's first token would otherwise land in the counters — and
    // bodies routinely carry secrets, so this is a DLP invariant, not a
    // cosmetic parser preference.
    let cmd = "cat > /tmp/p <<EOF\ncorrect-horse-battery-staple\nEOF\necho done";
    let (programs, _) = shell_usage_of(cmd);
    assert_eq!(programs, vec!["cat".to_string(), "echo".to_string()]);
}

#[test]
fn shell_usage_unterminated_heredoc_swallows_the_rest() {
    // No delimiter line ever arrives: everything after the operator must be
    // consumed (the safe direction), not counted.
    let (programs, _) = shell_usage_of("cat <<EOF\nsk-live-token-abc123");
    assert_eq!(programs, vec!["cat".to_string()]);
}

#[test]
fn shell_usage_heredoc_dash_tag_and_quoted_delimiter_terminate() {
    let cmd = "cat <<-EOF\n\tsecret-value-1\n\tEOF\ncat <<'X'\nsecret-value-2\nX\ntrue";
    let (programs, _) = shell_usage_of(cmd);
    assert_eq!(
        programs,
        vec!["cat".to_string(), "cat".to_string(), "true".to_string()]
    );
}

#[test]
fn shell_usage_herestring_is_not_a_heredoc() {
    // `<<<` has a one-line word target, not a body: the target is consumed by
    // the redirect stripper, nothing after it is swallowed.
    let (programs, _) = shell_usage_of("cat <<< secret-value-3 && git status");
    assert!(programs.contains(&"git".to_string()));
}

#[test]
fn shell_usage_two_heredocs_on_one_line_queue_in_order() {
    let cmd = "cat <<A <<B\nfirst-secret\nA\nsecond-secret\nB\nls";
    let (programs, _) = shell_usage_of(cmd);
    assert_eq!(programs, vec!["cat".to_string(), "ls".to_string()]);
}

#[test]
fn shell_usage_command_missing_or_non_string_is_witnessed_not_counted() {
    // Schema drift must leave a witness (tracing::warn) while still not
    // counting; here we pin the counting side of that contract.
    let malformed = [ToolUseRequest {
        id: "tu".into(),
        name: "Shell".into(),
        input: serde_json::json!({ "command": 42 }),
    }];
    assert!(collect_shell_usage_entries(&malformed, None).is_empty());
}

/// (#1106) Origin derivation reads only the stamps the spawning paths
/// already write: team/task ids win first, then the cron/wake headless
/// label or `{label}-{uuid}` session id, then fixture sessions.
#[test]
fn derive_turn_origin_reads_existing_stamps() {
    assert_eq!(
        derive_turn_origin(
            Some("team-1"),
            None,
            Some("sub-agent:builder"),
            Some("team-1-a")
        ),
        Some(TurnOrigin::Team)
    );
    assert_eq!(
        derive_turn_origin(
            None,
            Some("task-9"),
            Some("background-task:task-9"),
            Some("s")
        ),
        Some(TurnOrigin::Task)
    );
    assert_eq!(
        derive_turn_origin(None, None, Some("cron"), Some("cron-ab12cd34")),
        Some(TurnOrigin::Cron)
    );
    assert_eq!(
        derive_turn_origin(None, None, None, Some("cron-ab12cd34")),
        Some(TurnOrigin::Cron)
    );
    assert_eq!(
        derive_turn_origin(None, None, Some("wake"), Some("wake-ab12cd34")),
        Some(TurnOrigin::Wake)
    );
    assert_eq!(
        derive_turn_origin(None, None, Some("wake"), None),
        Some(TurnOrigin::Wake)
    );
    assert_eq!(
        derive_turn_origin(None, None, None, Some("fixture-run-3")),
        Some(TurnOrigin::Fixture)
    );
    // A session merely containing "fixture" is not a fixture run (#1119 review).
    assert_eq!(
        derive_turn_origin(None, None, None, Some("my-fixture-app")),
        None
    );
    // Ordinary interactive turns stay unattributed (NULL origin).
    assert_eq!(derive_turn_origin(None, None, None, Some("home")), None);
    assert_eq!(
        derive_turn_origin(None, None, Some("user"), Some("abc-web")),
        None
    );
    assert_eq!(derive_turn_origin(None, None, None, None), None);
    // Team wins over a stray task id (an executor never sets both).
    assert_eq!(
        derive_turn_origin(Some("t"), Some("k"), None, None),
        Some(TurnOrigin::Team)
    );
}

#[cfg(test)]
#[path = "health_tests.rs"]
mod health_tests;
