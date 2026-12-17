//! #1197: feed serialization and containment regressions.

use super::*;

fn temp_feed(tag: &str) -> (std::path::PathBuf, EventsFeed) {
    let dir =
        std::env::temp_dir().join(format!("kervan-events-test-{tag}-{}", uuid::Uuid::new_v4()));
    (dir.clone(), EventsFeed::open_in(dir).expect("open feed"))
}

#[test]
fn test_append_and_line_format() {
    let (dir, feed) = temp_feed("append");
    feed.emit(
        FeedEvent::new(EventKind::SessionWake)
            .agent("alpha")
            .reason("cron tick"),
    );
    feed.emit(
        FeedEvent::new(EventKind::TaskCompleted)
            .agent("beta")
            .extra("input_tokens", serde_json::json!(120)),
    );
    let lines = feed.read_tail(10).expect("read");
    assert_eq!(lines.len(), 2);
    let first: serde_json::Value = serde_json::from_str(&lines[0]).expect("valid jsonl");
    assert_eq!(first["kind"], "session.wake");
    assert_eq!(first["agent"], "alpha");
    assert!(first["ts"].is_string());
    // Stable field order prefix: ts then kind (three-consumer contract).
    assert!(lines[0].starts_with("{\"ts\":"));
    let second: serde_json::Value = serde_json::from_str(&lines[1]).expect("valid jsonl");
    assert_eq!(second["kind"], "task.completed");
    assert_eq!(second["input_tokens"], 120);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_whitelist_shape_and_unknown_kinds_absent() {
    // Every whitelisted kind serializes with its stable wire name.
    let kinds = [
        (EventKind::SessionWake, "session.wake"),
        (EventKind::SessionEnd, "session.end"),
        (EventKind::MailboxDelivered, "mailbox.delivered"),
        (EventKind::MailboxEscalation, "mailbox.escalation"),
        (EventKind::FixtureRunStart, "fixture.run.start"),
        (EventKind::FixtureRunEnd, "fixture.run.end"),
        (EventKind::FixtureRunSkip, "fixture.run.skip"),
        (EventKind::TaskCompleted, "task.completed"),
        (EventKind::DispatchRemote, "dispatch.remote"),
        (EventKind::RemoteToolExecuted, "remote_tool.executed"),
        (EventKind::TrustGranted, "trust.granted"),
        (EventKind::TrustRevoked, "trust.revoked"),
        (EventKind::TrustPrompted, "trust.prompted"),
        (EventKind::TrustBlocked, "trust.blocked"),
        (EventKind::WorkspaceUntrusted, "workspace.untrusted"),
        (EventKind::SkillScriptAllowed, "skill.script_allowed"),
        (EventKind::CronRunStart, "cron.run.start"),
        (EventKind::CronRunEnd, "cron.run.end"),
        (EventKind::CronRunSkip, "cron.run.skip"),
        (EventKind::TaskStarted, "task.started"),
        (EventKind::TaskSkipped, "task.skipped"),
        (EventKind::WakeSkipped, "wake.skipped"),
    ];
    for (kind, name) in kinds {
        assert_eq!(kind.as_str(), name);
    }
}

/// (#1104) The scheduler-lifecycle kinds round-trip through a real
/// feed file with their established `ok`/`reason` extras discipline.
#[test]
fn test_scheduler_lifecycle_kinds_round_trip() {
    let (dir, feed) = temp_feed("sched");
    feed.emit(
        FeedEvent::new(EventKind::CronRunStart)
            .agent("nightly")
            .correlation_id("job-1"),
    );
    feed.emit(
        FeedEvent::new(EventKind::CronRunEnd)
            .agent("nightly")
            .correlation_id("job-1")
            .extra("ok", serde_json::json!(true)),
    );
    feed.emit(
        FeedEvent::new(EventKind::CronRunSkip)
            .agent("nightly")
            .correlation_id("job-1")
            .reason("concurrency-cap"),
    );
    feed.emit(
        FeedEvent::new(EventKind::TaskStarted)
            .agent("task-1")
            .correlation_id("task-1"),
    );
    feed.emit(
        FeedEvent::new(EventKind::TaskSkipped)
            .agent("agent-2")
            .correlation_id("team-1")
            .reason("budget reached"),
    );
    feed.emit(
        FeedEvent::new(EventKind::WakeSkipped)
            .agent("sub-1")
            .correlation_id("entry-1")
            .reason("rate-limited"),
    );

    let lines = feed.read_tail(10).expect("read");
    let kinds: Vec<String> = lines
        .iter()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).expect("jsonl");
            v["kind"].as_str().expect("kind string").to_string()
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "cron.run.start",
            "cron.run.end",
            "cron.run.skip",
            "task.started",
            "task.skipped",
            "wake.skipped"
        ]
    );
    let end: serde_json::Value = serde_json::from_str(&lines[1]).expect("jsonl");
    assert_eq!(end["ok"], serde_json::json!(true));
    let skip: serde_json::Value = serde_json::from_str(&lines[4]).expect("jsonl");
    assert_eq!(skip["reason"], "budget reached");
    assert_eq!(skip["correlation_id"], "team-1");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_scrub_redacts_secrets_in_fields() {
    let scrubber = WireScrubber::default();
    let event = FeedEvent::new(EventKind::MailboxDelivered)
        .agent("agent-a")
        .reason("token sk-ant-api03-abcdef1234567890abcdef1234567890 leaked");
    let line = encode_feed_line(&event, &scrubber, "2026-10-15T00:00:00Z");
    assert!(
        !line.contains("sk-ant-api03"),
        "line must not contain raw key: {line}"
    );
    assert!(line.contains("[REDACTED_SECRET]"));
    let parsed: serde_json::Value =
        serde_json::from_str(&line).expect("scrubbed line stays valid JSON");
    assert_eq!(parsed["kind"], "mailbox.delivered");
    let (dir, feed) = temp_feed("scrub");
    feed.emit(event);
    let lines = feed.read_tail(1).expect("read");
    assert!(!lines[0].contains("sk-ant-api03"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_rotation_moves_to_live_1() {
    let (dir, feed) = temp_feed("rotate");
    // Grow the live file beyond the rotation threshold, then emit; the
    // writer must rotate it to live.1.jsonl and start a fresh live file.
    let live = dir.join(FEED_FILE_NAME);
    std::fs::write(&live, vec![b'x'; (FEED_ROTATE_BYTES + 1024) as usize]).expect("grow");
    feed.emit(FeedEvent::new(EventKind::DispatchRemote).agent("node-1"));
    let rotated = dir.join(FEED_ROTATED_NAME);
    assert!(rotated.exists(), "rotated file must exist");
    let rotated_len = std::fs::metadata(&rotated).expect("meta").len();
    assert!(rotated_len >= FEED_ROTATE_BYTES);
    let fresh = std::fs::metadata(&live).expect("live meta").len();
    assert!(fresh < FEED_ROTATE_BYTES);
    let lines = feed.read_tail(5).expect("read");
    assert_eq!(lines.len(), 1);
    let parsed: serde_json::Value = serde_json::from_str(&lines[0]).expect("jsonl");
    assert_eq!(parsed["kind"], "dispatch.remote");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_append_only_crash_safety_many_lines() {
    let (dir, feed) = temp_feed("crash");
    for i in 0..200 {
        feed.emit(FeedEvent::new(EventKind::FixtureRunStart).reason(format!("run {i}")));
    }
    let lines = feed.read_tail(1000).expect("read");
    assert_eq!(lines.len(), 200);
    for line in &lines {
        assert!(serde_json::from_str::<serde_json::Value>(line).is_ok());
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// #1197: structured extras (the live CAS / rollup callers) must be
/// scrubbed at every depth before the line reaches durable JSONL.
#[test]
fn test_scrub_redacts_secrets_in_nested_extras() {
    let scrubber = WireScrubber::default();
    let event = FeedEvent::new(EventKind::DispatchRemote)
        .extra(
            "cas_return",
            serde_json::json!({
                "path": "out/report.md",
                "nested": [{
                    "peer": "sk-ant-api03-abcdef1234567890abcdef1234567890",
                    "list": ["Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.abcdef"]
                }]
            }),
        )
        .extra("ok", serde_json::json!(true));
    let line = encode_feed_line(&event, &scrubber, "2026-12-17T00:00:00Z");
    assert!(!line.contains("sk-ant-api03"), "{line}");
    assert!(!line.contains("eyJhbGciOiJIUzI1Ni"), "{line}");
    let parsed: serde_json::Value = serde_json::from_str(&line).expect("valid JSONL");
    assert_eq!(
        parsed["cas_return"]["nested"][0]["peer"],
        "[REDACTED_SECRET]"
    );
    assert_eq!(
        parsed["cas_return"]["nested"][0]["list"][0],
        "[REDACTED_SECRET]"
    );
    assert_eq!(parsed["cas_return"]["path"], "out/report.md");
    assert_eq!(parsed["ok"], true);

    let (dir, feed) = temp_feed("nested-extras");
    feed.emit(event);
    let lines = feed.read_tail(1).expect("read");
    assert!(!lines[0].contains("sk-ant-api03"));
    assert!(!lines[0].contains("eyJhbGciOiJIUzI1Ni"));
    let _ = std::fs::remove_dir_all(dir);
}

/// #1197: the fallback handle must drop records without ever opening a
/// predictable tmp path (a pre-planted symlink was the attack surface).
#[test]
fn test_dead_handle_never_reopens_a_path() {
    let feed = dead_handle();
    feed.emit(FeedEvent::new(EventKind::SessionWake).agent("alpha"));
    let inner = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
    assert!(inner.dead);
    assert!(inner.file.is_none());
    assert!(inner.path.as_os_str().is_empty());
    drop(inner);
    // ensure_handle must stay a no-op even after several emits.
    for _ in 0..3 {
        feed.emit(FeedEvent::new(EventKind::SessionEnd));
    }
    let inner = feed.inner.lock().unwrap_or_else(|e| e.into_inner());
    assert!(inner.file.is_none());
    assert!(inner.path.as_os_str().is_empty());
}
