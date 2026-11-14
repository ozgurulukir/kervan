// Fleet-feed audit records for the workspace trust gate. Every builder is a
// pure constructor so tests can pin kind + correlation_id without a feed;
// `emit_to` routes to an explicit feed (bin tests) or the process-global
// one (daemon/CLI runtime).

use super::TrustedWorkspace;
use crate::mesh::events_feed::{emit_global, EventKind, EventsFeed, FeedEvent};

/// Emit a feed event through the explicit feed when the caller has one (bin
/// tests), else through the process-global feed (daemon/CLI runtime, a no-op
/// until the bootstrap installs it — keeping library tests hermetic).
pub fn emit_to(feed: Option<&EventsFeed>, event: FeedEvent) {
    match feed {
        Some(f) => f.emit(event),
        None => emit_global(event),
    }
}

/// `trust.granted` audit record for a newly created registry entry (or an
/// unpersisted one-shot grant).
pub fn granted_event(entry: &TrustedWorkspace, one_shot: bool) -> FeedEvent {
    let mut event = FeedEvent::new(EventKind::TrustGranted)
        .correlation_id(entry.path_sha256.clone())
        .extra("canonical_path", serde_json::json!(entry.canonical_path))
        .extra("scope", serde_json::json!(entry.scope))
        .extra("via", serde_json::json!(entry.via));
    if one_shot {
        event = event.extra("one_shot", serde_json::json!(true));
    }
    event
}

/// `trust.revoked` audit record.
pub fn revoked_event(entry: &TrustedWorkspace) -> FeedEvent {
    FeedEvent::new(EventKind::TrustRevoked)
        .correlation_id(entry.path_sha256.clone())
        .extra("canonical_path", serde_json::json!(entry.canonical_path))
}

/// `trust.prompted` audit record: the interactive card was shown.
pub fn prompted_event(canonical_path: &str, path_sha: &str) -> FeedEvent {
    FeedEvent::new(EventKind::TrustPrompted)
        .correlation_id(path_sha.to_string())
        .extra("canonical_path", serde_json::json!(canonical_path))
}

/// `trust.blocked` audit record: fail-closed refusal (headless) or an
/// operator exit choice on the card.
pub fn blocked_event(canonical_path: &str, path_sha: &str, reason: &str) -> FeedEvent {
    FeedEvent::new(EventKind::TrustBlocked)
        .correlation_id(path_sha.to_string())
        .extra("canonical_path", serde_json::json!(canonical_path))
        .extra("reason", serde_json::json!(reason))
}

/// `trust.blocked` audit record for a project-scope skill hidden by the
/// fail-closed workspace trust gate (#321). Shares kind and registry key
/// with [`blocked_event`]; `reason` distinguishes the skill-discovery
/// refusal from the session-level ones and the `skill` extra names the
/// hidden entry.
pub fn skill_blocked_event(canonical_path: &str, path_sha: &str, skill_name: &str) -> FeedEvent {
    blocked_event(canonical_path, path_sha, "skill-from-untrusted-workspace")
        .extra("skill", serde_json::json!(skill_name))
}

/// `skill.script_allowed` audit record (#334): a Bash invocation whose
/// command resolved exclusively to paths under an ACTIVATED skill's own
/// directory was permitted inside a READ-ONLY trusted scope because the
/// operator opted in with `trust_gate.allow_skill_scripts`. One record per
/// permitted invocation; `command` is the truncated (200-char) command so
/// the audit trail can be inspected without unbounded payloads.
pub fn skill_script_allowed_event(activated_dir: &str, command: &str) -> FeedEvent {
    let truncated: String = command.chars().take(200).collect();
    FeedEvent::new(EventKind::SkillScriptAllowed)
        .extra("skill_directory", serde_json::json!(activated_dir))
        .extra("command", serde_json::json!(truncated))
}

/// `workspace.untrusted` shadow-mode informational record: the gate is off
/// but an untrusted workspace was seen. Audit only — behavior is unchanged.
pub fn workspace_untrusted_event(canonical_path: &str, path_sha: &str) -> FeedEvent {
    FeedEvent::new(EventKind::WorkspaceUntrusted)
        .correlation_id(path_sha.to_string())
        .extra("canonical_path", serde_json::json!(canonical_path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::trust::{build_entry, TrustGrantVia, TrustScope};
    use std::path::Path;

    #[test]
    fn trust_feed_events_carry_kind_and_registry_key() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let entry = build_entry(&ws, TrustScope::Full, TrustGrantVia::Env);
        let sha = entry.path_sha256.clone();

        assert_eq!(granted_event(&entry, false).kind, EventKind::TrustGranted);
        assert_eq!(revoked_event(&entry).kind, EventKind::TrustRevoked);
        assert_eq!(
            prompted_event(&entry.canonical_path, &sha).kind,
            EventKind::TrustPrompted
        );
        assert_eq!(
            blocked_event(&entry.canonical_path, &sha, "headless").kind,
            EventKind::TrustBlocked
        );
        let skill_event = skill_blocked_event(&entry.canonical_path, &sha, "proj-skill");
        assert_eq!(skill_event.kind, EventKind::TrustBlocked);
        assert_eq!(skill_event.correlation_id.as_deref(), Some(sha.as_str()));
        assert!(skill_event
            .extra
            .contains(&("skill".to_string(), serde_json::json!("proj-skill"))));
        assert!(skill_event.extra.contains(&(
            "reason".to_string(),
            serde_json::json!("skill-from-untrusted-workspace")
        )));
        assert_eq!(
            workspace_untrusted_event(&entry.canonical_path, &sha).kind,
            EventKind::WorkspaceUntrusted
        );
        // #334: one audit record per permitted bundled-script invocation.
        let long = "x".repeat(500);
        let script_event = skill_script_allowed_event("/skills/demo", &long);
        assert_eq!(script_event.kind, EventKind::SkillScriptAllowed);
        assert_eq!(
            script_event
                .extra
                .iter()
                .find(|(k, _)| k == "command")
                .and_then(|(_, v)| v.as_str())
                .map(str::len),
            Some(200),
            "command must be truncated to 200 chars"
        );
        assert_eq!(
            granted_event(&entry, false).correlation_id.as_deref(),
            Some(sha.as_str())
        );
    }

    #[test]
    fn emit_to_explicit_feed_writes_records() {
        let tmp = tempfile::TempDir::new().unwrap();
        let feed = EventsFeed::open_in(tmp.path().to_path_buf()).unwrap();
        emit_to(Some(&feed), workspace_untrusted_event("/ws", "abc"));
        emit_to(
            Some(&feed),
            granted_event(
                &build_entry(Path::new("/ws"), TrustScope::Full, TrustGrantVia::Cli),
                true,
            ),
        );
        let content =
            std::fs::read_to_string(tmp.path().join("live.jsonl")).expect("feed file written");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "{content}");
        assert!(
            lines[0].contains("\"kind\":\"workspace.untrusted\""),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains("\"kind\":\"trust.granted\""),
            "{}",
            lines[1]
        );
        assert!(lines[1].contains("\"one_shot\":true"), "{}", lines[1]);

        // #334: the allowance audit line lands on the same feed.
        emit_to(
            Some(&feed),
            skill_script_allowed_event("/skills/demo", "bash /skills/demo/run.sh"),
        );
        let content = std::fs::read_to_string(tmp.path().join("live.jsonl")).unwrap();
        assert!(
            content.contains("\"kind\":\"skill.script_allowed\""),
            "{content}"
        );
        assert!(content.contains("/skills/demo"), "{content}");
    }
}
