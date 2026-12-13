// Fleet Event Feed (Plan 24A) — one substrate, three consumers.
//
// Invariant: a single append-only JSONL feed at `~/.kervan/events/live.jsonl`
// records fleet activity for (1) the reactive SmartUI timeline, (2) telemetry
// (24C), and (3) fixture history (24D). Every payload field passes through the
// WireScrubber before serialization, so the feed can never leak secrets.
// Append-only line writes (`write_all` + `flush`) are crash-safe per line;
// rotation at 1 MB renames the live file to `live.1.jsonl`. The threshold
// deliberately stays under the web gateway's 2 MiB data-file cap
// (`MAX_DATA_FILE_BYTES` in dataChannel.ts) so a live feed file is always
// servable — rotate-before-cap is a cross-language contract.
//
// Wiring choice (v1, documented): emit sites use a process-global
// `OnceLock<Arc<EventsFeed>>` instead of a kit-held field. The emit sites
// (wake manager, mailbox drain, team executor, remote dispatch) live in
// struct contexts that do not all carry the kit, and threading an `Arc`
// through every constructor for an observability-only feed would touch
// dozens of signatures. The daemon bootstrap installs the global via
// `init_global_default()`; before that install — and in test runs, which
// never install it — `emit_global` is a no-op, keeping `cargo test`
// hermetic (no writes to the real home feed). The feed Mutex is held across
// the single-line append (a bounded, sub-millisecond local write): a
// deliberate deviation from the no-blocking-I/O-under-lock guidance for a
// line-sized observability sink; the only multi-syscall path is the
// one-rename rotation.

use crate::mesh::wire_scrubber::WireScrubber;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

/// Rotation threshold: the live feed rolls over to `live.1.jsonl` at 1 MB.
/// Must stay below the web gateway's 2 MiB data-file cap (MAX_DATA_FILE_BYTES
/// in gateways/web/src/dataChannel.ts) so the live file is always servable —
/// enforced at compile time.
pub const FEED_ROTATE_BYTES: u64 = 1024 * 1024;
const _: () = assert!(FEED_ROTATE_BYTES < 2 * 1024 * 1024);

/// Feed file name inside the events directory.
pub const FEED_FILE_NAME: &str = "live.jsonl";

/// Rotated (previous generation) feed file name.
pub const FEED_ROTATED_NAME: &str = "live.1.jsonl";

/// Whitelisted feed event kinds. Unknown kinds are rejected — the feed format
/// is a stable contract for three consumers, so ad-hoc kinds are not allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    SessionWake,
    SessionEnd,
    MailboxDelivered,
    MailboxEscalation,
    FixtureRunStart,
    FixtureRunEnd,
    FixtureRunSkip,
    TaskCompleted,
    DispatchRemote,
    // #412: one audit record per inbound meta-tool execution attempt on a
    // node (granted or refused by the tier/tenant gates).
    RemoteToolExecuted,
    // Workspace trust gate (Phase 1, shadow mode). Additive kinds — feed
    // consumers key on the `kind` string and must tolerate unknown values.
    TrustGranted,
    TrustRevoked,
    TrustPrompted,
    TrustBlocked,
    WorkspaceUntrusted,
    // #334: an activated skill's bundled script ran inside a read-only
    // trusted scope under `trust_gate.allow_skill_scripts`.
    SkillScriptAllowed,
    // #1104: cron + background-task lifecycles and every scheduler skip
    // path (team agent, wake guard) — governance refusals are auditable
    // in the feed, not only in logs/memory (the #172 fixture precedent).
    CronRunStart,
    CronRunEnd,
    CronRunSkip,
    TaskStarted,
    TaskSkipped,
    WakeSkipped,
}

impl EventKind {
    /// Stable wire name for the `kind` field (consumers key on this).
    pub fn as_str(&self) -> &'static str {
        match self {
            EventKind::SessionWake => "session.wake",
            EventKind::SessionEnd => "session.end",
            EventKind::MailboxDelivered => "mailbox.delivered",
            EventKind::MailboxEscalation => "mailbox.escalation",
            EventKind::FixtureRunStart => "fixture.run.start",
            EventKind::FixtureRunEnd => "fixture.run.end",
            EventKind::FixtureRunSkip => "fixture.run.skip",
            EventKind::TaskCompleted => "task.completed",
            EventKind::DispatchRemote => "dispatch.remote",
            EventKind::RemoteToolExecuted => "remote_tool.executed",
            EventKind::TrustGranted => "trust.granted",
            EventKind::TrustRevoked => "trust.revoked",
            EventKind::TrustPrompted => "trust.prompted",
            EventKind::TrustBlocked => "trust.blocked",
            EventKind::WorkspaceUntrusted => "workspace.untrusted",
            EventKind::SkillScriptAllowed => "skill.script_allowed",
            EventKind::CronRunStart => "cron.run.start",
            EventKind::CronRunEnd => "cron.run.end",
            EventKind::CronRunSkip => "cron.run.skip",
            EventKind::TaskStarted => "task.started",
            EventKind::TaskSkipped => "task.skipped",
            EventKind::WakeSkipped => "wake.skipped",
        }
    }
}

/// One feed record. Optional payload fields are scrubbed individually, so the
/// serialized line is always valid JSONL (scrubbing never corrupts structure).
/// `kind` is mandatory — every line carries a whitelisted wire name.
#[derive(Debug, Clone)]
pub struct FeedEvent {
    pub kind: EventKind,
    pub agent: Option<String>,
    pub node: Option<String>,
    pub reason: Option<String>,
    pub correlation_id: Option<String>,
    /// Extra usage fields (e.g. tokens, cost) merged into the record.
    pub extra: Vec<(String, serde_json::Value)>,
}

impl FeedEvent {
    pub fn new(kind: EventKind) -> Self {
        Self {
            kind,
            agent: None,
            node: None,
            reason: None,
            correlation_id: None,
            extra: Vec::new(),
        }
    }

    pub fn agent(mut self, agent: impl Into<String>) -> Self {
        self.agent = Some(agent.into());
        self
    }

    pub fn node(mut self, node: impl Into<String>) -> Self {
        self.node = Some(node.into());
        self
    }

    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn correlation_id(mut self, id: impl Into<String>) -> Self {
        self.correlation_id = Some(id.into());
        self
    }

    pub fn extra(mut self, key: &str, value: serde_json::Value) -> Self {
        self.extra.push((key.to_string(), value));
        self
    }
}

/// Serialize a feed event to one scrubbed JSONL line (no trailing newline).
/// `ts` is RFC 3339 UTC. Every string payload field passes through the
/// scrubber, so the returned line is always parseable JSON with redacted
/// secrets.
fn encode_feed_line(event: &FeedEvent, scrubber: &WireScrubber, ts: &str) -> String {
    // Assembled in insertion order (serde_json::Map would sort keys
    // alphabetically, breaking the stable "ts then kind" prefix contract).
    let mut parts: Vec<String> = Vec::with_capacity(6 + event.extra.len());
    parts.push(format!(
        "\"ts\":{}",
        serde_json::to_string(ts).unwrap_or_else(|_| "\"\"".into())
    ));
    parts.push(format!(
        "\"kind\":{}",
        serde_json::to_string(event.kind.as_str()).unwrap_or_else(|_| "\"\"".into())
    ));
    let scrub_opt =
        |s: &Option<String>| -> Option<String> { s.as_ref().map(|v| scrubber.scrub_text(v)) };
    for (key, value) in [
        ("agent", scrub_opt(&event.agent)),
        ("node", scrub_opt(&event.node)),
        ("reason", scrub_opt(&event.reason)),
        ("correlation_id", scrub_opt(&event.correlation_id)),
    ] {
        if let Some(v) = value {
            parts.push(format!(
                "\"{key}\":{}",
                serde_json::to_string(&v).unwrap_or_else(|_| "\"\"".into())
            ));
        }
    }
    for (key, value) in &event.extra {
        // Extra scalar string values are scrubbed too; structured values are
        // serialized as-is (they must not embed secrets — caller's contract).
        match value {
            serde_json::Value::String(s) => {
                parts.push(format!(
                    "\"{key}\":{}",
                    serde_json::to_string(&scrubber.scrub_text(s))
                        .unwrap_or_else(|_| "\"\"".into())
                ));
            }
            other => {
                parts.push(format!(
                    "\"{key}\":{}",
                    serde_json::to_string(other).unwrap_or_else(|_| "null".into())
                ));
            }
        }
    }
    format!("{{{}}}", parts.join(","))
}

/// Append-only JSONL event feed writer with size-based rotation.
pub struct EventsFeed {
    inner: Mutex<FeedInner>,
    scrubber: WireScrubber,
}

struct FeedInner {
    path: PathBuf,
    file: Option<File>,
}

impl EventsFeed {
    /// Creates a feed writer for `dir/live.jsonl`, creating `dir` if needed.
    pub fn open_in(dir: PathBuf) -> std::io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let path = dir.join(FEED_FILE_NAME);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            inner: Mutex::new(FeedInner {
                path,
                file: Some(file),
            }),
            scrubber: WireScrubber::default(),
        })
    }

    /// Default feed location: `<state root>/events/live.jsonl` — the empty
    /// sentinel when no state root resolves, so a reader finds nothing instead
    /// of a cwd-relative feed (#669).
    pub fn default_path() -> PathBuf {
        crate::brand::state_path(&format!("events/{FEED_FILE_NAME}"))
    }

    /// Creates a feed writer at the default state-root location. `NotFound`
    /// when no state root resolves: the caller degrades to a dropped-record
    /// handle rather than writing somewhere discovery never looks (#669).
    pub fn open_default() -> std::io::Result<Self> {
        let dir = crate::brand::state_dir("events").ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no state root (KERVAN_HOME / HOME) for the event feed",
            )
        })?;
        Self::open_in(dir)
    }

    /// Appends one scrubbed feed record. Errors are swallowed by design —
    /// observability must never break the emitting code path.
    pub fn emit(&self, event: FeedEvent) {
        let ts = chrono::Utc::now().to_rfc3339();
        let line = encode_feed_line(&event, &self.scrubber, &ts);
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        // Handle unavailable (I/O error): drop the record silently —
        // observability must never break the emitting path.
        if self.ensure_handle(&mut inner).is_err() {
            return;
        }
        let Some(file) = inner.file.as_mut() else {
            return;
        };
        let _ = file.write_all(line.as_bytes());
        let _ = file.write_all(b"\n");
        let _ = file.flush();
    }

    /// Re-opens the live file, rotating first when the current generation has
    /// reached [`FEED_ROTATE_BYTES`]. Rotation renames `live.jsonl` to
    /// `live.1.jsonl` (replacing any older generation).
    fn ensure_handle(&self, inner: &mut FeedInner) -> std::io::Result<()> {
        let needs_reopen = match inner.file.as_ref() {
            Some(file) => {
                // Refresh metadata; a missing file (rotated away underneath
                // us or deleted) also forces a reopen.
                match file.metadata() {
                    Ok(meta) => meta.len() >= FEED_ROTATE_BYTES,
                    Err(_) => true,
                }
            }
            None => true,
        };
        if !needs_reopen {
            return Ok(());
        }
        if let Ok(meta) = fs::metadata(&inner.path) {
            if meta.len() >= FEED_ROTATE_BYTES {
                let rotated = inner.path.with_file_name(FEED_ROTATED_NAME);
                let _ = fs::remove_file(&rotated);
                let _ = fs::rename(&inner.path, &rotated);
            }
        }
        inner.file = Some(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&inner.path)?,
        );
        Ok(())
    }
}

static FEED: OnceLock<Arc<EventsFeed>> = OnceLock::new();

/// Last-resort handle for a system with no writable directory at all.
/// `emit` swallows the ensure_handle error, so records are silently
/// dropped and no emit site can panic.
fn dead_handle() -> EventsFeed {
    EventsFeed {
        inner: Mutex::new(FeedInner {
            path: std::env::temp_dir().join("kervan-events-dead"),
            file: None,
        }),
        scrubber: WireScrubber::default(),
    }
}

/// Install the global feed at the default home location. Called once by the
/// daemon bootstrap; first install wins for the process lifetime.
pub fn init_global_default() -> &'static Arc<EventsFeed> {
    match crate::brand::state_dir("events") {
        Some(dir) => init_global_at(dir),
        // No state root: install the dead handle so `emit_global` is a no-op
        // for this process, exactly as in a test build (#669).
        None => FEED.get_or_init(|| Arc::new(dead_handle())),
    }
}

/// Install the global feed against an explicit directory (first caller wins;
/// daemon-bootstrap seam). Falls back to the default home, then to a dead
/// handle that silently drops records — the feed must never take the daemon
/// down at startup.
pub fn init_global_at(dir: PathBuf) -> &'static Arc<EventsFeed> {
    FEED.get_or_init(|| {
        let opened = EventsFeed::open_in(dir).or_else(|_| EventsFeed::open_default());
        match opened {
            Ok(feed) => Arc::new(feed),
            Err(_) => Arc::new(dead_handle()),
        }
    })
}

/// Fire-and-forget emit against the global feed. A no-op until the daemon
/// bootstrap installs the feed, so library tests never write the real home
/// feed. Never panics; the caller never blocks beyond a single line append.
pub fn emit_global(event: FeedEvent) {
    if let Some(feed) = FEED.get() {
        feed.emit(event);
    }
}

#[cfg(test)]
impl EventsFeed {
    /// Test-only tail read; production consumers go through the gateway.
    fn read_tail(&self, max_lines: usize) -> std::io::Result<Vec<String>> {
        let path = self.inner.lock().ok().map(|i| i.path.clone());
        let Some(path) = path else {
            return Ok(Vec::new());
        };
        let content = fs::read_to_string(path).unwrap_or_default();
        let lines: Vec<String> = content.lines().map(str::to_string).collect();
        let skip = lines.len().saturating_sub(max_lines);
        Ok(lines.into_iter().skip(skip).collect())
    }
}

// 24C telemetry knob note: the team-rollup gate (`teams.telemetry_emit`) lives
// on `TeamExecutor` (`with_telemetry_emit`) and is ANDed there with the
// per-team `emit_rollup` flag — NOT here, where a process global would make
// library tests order-dependent. The feed itself stays unconditional: session
// wake/end, mailbox, and the per-agent `task.completed` usage lines always
// emit, so the feed remains a complete audit substrate.
#[cfg(test)]
mod tests {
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
}
