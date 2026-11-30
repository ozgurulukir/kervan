//! One daemon-wide sample shared by `sessionsList` (#776) and `health` (#777).
//!
//! Both RPCs call [`sample`]: `sessionsList` asks for per-session rows, the
//! pre-handshake `health` asks for aggregate counts only. Sampling once per
//! call keeps the two payloads from disagreeing about the same moment, and the
//! field names mirror `session.info` so there is one vocabulary for a session.

use std::collections::HashSet;
use std::time::Instant;

use serde::Serialize;

use super::shared_session::{PruneStats, SessionRegistry, SharedSession};

/// Cap on persisted-only rows merged into `sessionsList`. The registry is
/// pruned by the retention pass (`session_maintenance`, #805), but the cap
/// stays: a fresh state root or a long retention window can still hold more
/// rows than an operator wants to read, so callers feed this the
/// oldest-activity entries first and the newest by `last_active` win the
/// bounded tail.
pub const MAX_PERSISTED_SESSIONS: usize = 100;

/// One row of the session list. Field names follow `session.info` where they
/// overlap (`cwd`, `model`, `client_count` → `attached_clients`, `last_active`
/// → `last_active_at`); `kind` is derived from the session id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SessionSnapshot {
    pub session_id: String,
    pub kind: String,
    pub cwd: String,
    pub model: String,
    pub attached_clients: usize,
    pub turn_busy: bool,
    pub last_active_at: String,
}

/// Aggregate process/session stats. `sessions` is empty for `health`, which
/// must never expose per-session workspace data before the trust gate.
#[derive(Clone, Debug, Serialize)]
pub struct DaemonSnapshot {
    pub uptime_s: u64,
    pub version: &'static str,
    pub live_sessions: usize,
    pub attached_clients: usize,
    /// Registry rows the retention pass has removed since this daemon started
    /// (#805): the maintenance is reported, never silent.
    pub pruned_total: u64,
    /// RFC 3339 time of the last retention attempt; `None` = not yet run.
    pub last_prune_at: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<SessionSnapshot>,
}

/// Derive the operator-facing session kind from the id the daemon itself
/// constructs (`home`, `<cwd-hash>-web`, `team-<team>-<agent>`, …). No second
/// registry of session types: the id is the authority for live sessions.
pub fn session_kind(session_id: &str) -> &'static str {
    if session_id == "home" {
        "home"
    } else if session_id.starts_with("team-") {
        "team_agent"
    } else if session_id.contains("fixture") {
        "fixture"
    } else if session_id.ends_with("-mesh-cli") {
        "mesh-cli"
    } else if session_id.ends_with("-web") {
        "web"
    } else if session_id.ends_with("-tui") {
        "tui"
    } else {
        "user"
    }
}

/// Build the snapshot from already-sampled rows. Kept pure so the aggregate
/// arithmetic is testable with a fake registry's rows, without a live daemon.
pub fn build_snapshot(
    sessions: Vec<SessionSnapshot>,
    live_sessions: usize,
    attached_clients: usize,
    pruning: PruneStats,
    started_at: Instant,
) -> DaemonSnapshot {
    DaemonSnapshot {
        uptime_s: started_at.elapsed().as_secs(),
        version: env!("CARGO_PKG_VERSION"),
        live_sessions,
        attached_clients,
        pruned_total: pruning.pruned_total,
        last_prune_at: pruning.last_prune_at,
        sessions,
    }
}

/// Sample the registry once. `include_sessions = false` skips engine reads —
/// those can park behind a compaction — and returns aggregate counts only.
pub async fn sample(
    registry: &SessionRegistry,
    started_at: Instant,
    include_sessions: bool,
) -> DaemonSnapshot {
    let live = registry.live_sessions().await;
    let pruning = registry.prune_stats().await;
    let live_sessions = live.len();
    let mut attached_clients = 0usize;
    let mut sessions = Vec::with_capacity(if include_sessions { live_sessions } else { 0 });
    for (id, session) in live {
        let clients = session.client_count().await;
        attached_clients += clients;
        if include_sessions {
            sessions.push(sample_session(&id, &session, clients).await);
        }
    }
    build_snapshot(
        sessions,
        live_sessions,
        attached_clients,
        pruning,
        started_at,
    )
}

async fn sample_session(
    id: &str,
    session: &SharedSession,
    attached_clients: usize,
) -> SessionSnapshot {
    // Sampled last, like `session.info`: `engine_read` can park behind a
    // compaction, so a busy flag taken earlier would describe a stale moment.
    let (cwd, model) = {
        let engine = session.engine_read().await;
        (
            engine.get_cwd().to_string_lossy().to_string(),
            engine.get_model().to_string(),
        )
    };
    SessionSnapshot {
        session_id: id.to_string(),
        kind: session_kind(id).to_string(),
        cwd,
        model,
        attached_clients,
        turn_busy: session.has_active_submitter().await,
        last_active_at: session.last_active().await,
    }
}

/// Outcome of merging the persisted index into the live rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistedMerge {
    /// Every persisted user/home entry, including the ones outside the window.
    pub total: usize,
    /// Persisted entries the payload does not represent: outside the retained
    /// window and not backed by a live row. A persisted entry whose session is
    /// live is represented by that live row, so it is never counted here.
    pub hidden: usize,
}

/// Append persisted-only rows from the bounded tail of `persisted` (oldest
/// activity first, newest kept). A live session always wins over its persisted
/// snapshot. Returns the unbounded total and the number of persisted entries
/// the payload does not represent.
pub fn merge_persisted(
    rows: &mut Vec<SessionSnapshot>,
    persisted: Vec<(String, String)>,
    live_ids: &HashSet<String>,
) -> PersistedMerge {
    let total = persisted.len();
    let start = total.saturating_sub(MAX_PERSISTED_SESSIONS);
    let mut represented = 0usize;
    for (index, (session_id, cwd)) in persisted.into_iter().enumerate() {
        if live_ids.contains(&session_id) {
            // The live row already represents this persisted entry, even when
            // it sits outside the retained window.
            represented += 1;
            continue;
        }
        if index < start {
            continue;
        }
        rows.push(SessionSnapshot {
            kind: session_kind(&session_id).to_string(),
            session_id,
            cwd,
            model: String::new(),
            attached_clients: 0,
            turn_busy: false,
            last_active_at: String::new(),
        });
        represented += 1;
    }
    PersistedMerge {
        total,
        hidden: total - represented,
    }
}

/// `health` reply: daemon-wide counts only, safe before `initialize`. The
/// retention counters belong here because they are daemon-level facts — no
/// workspace detail, so nothing crosses the pre-handshake boundary (#805).
pub fn health_payload(snapshot: &DaemonSnapshot) -> serde_json::Value {
    serde_json::json!({
        "uptime_s": snapshot.uptime_s,
        "version": snapshot.version,
        "live_sessions": snapshot.live_sessions,
        "attached_clients": snapshot.attached_clients,
        "pruned_total": snapshot.pruned_total,
        "last_prune_at": snapshot.last_prune_at,
    })
}

/// `sessionsList` reply: the sampled rows plus the bounded persisted merge.
pub fn sessions_payload(
    snapshot: &DaemonSnapshot,
    persisted_total: usize,
    persisted_hidden: usize,
) -> serde_json::Value {
    serde_json::json!({
        "uptime_s": snapshot.uptime_s,
        "live_sessions": snapshot.live_sessions,
        "attached_clients": snapshot.attached_clients,
        "sessions": snapshot.sessions,
        "persisted_total": persisted_total,
        "persisted_hidden": persisted_hidden,
        "truncated": persisted_hidden > 0,
        "pruned_total": snapshot.pruned_total,
        "last_prune_at": snapshot.last_prune_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, clients: usize) -> SessionSnapshot {
        SessionSnapshot {
            session_id: id.to_string(),
            kind: session_kind(id).to_string(),
            cwd: "/tmp/ws".to_string(),
            model: "test-model".to_string(),
            attached_clients: clients,
            turn_busy: id == "abc-web",
            last_active_at: "2026-11-30T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn session_kind_uses_the_id_the_daemon_constructs() {
        assert_eq!(session_kind("home"), "home");
        assert_eq!(session_kind("abc-web"), "web");
        assert_eq!(session_kind("abc-tui"), "tui");
        assert_eq!(session_kind("abc-mesh-cli"), "mesh-cli");
        assert_eq!(session_kind("team-t1-a0"), "team_agent");
        assert_eq!(session_kind("fixture-7"), "fixture");
        assert_eq!(session_kind("abc-cli"), "user");
    }

    #[test]
    fn build_snapshot_aggregates_one_sample_of_each_row() {
        let started = Instant::now();
        let snapshot = build_snapshot(
            vec![row("abc-web", 2), row("home", 1)],
            2,
            3,
            PruneStats::default(),
            started,
        );
        assert_eq!(snapshot.live_sessions, 2);
        assert_eq!(snapshot.attached_clients, 3);
        assert_eq!(snapshot.sessions.len(), 2);
        assert_eq!(snapshot.sessions[0].kind, "web");
        assert!(snapshot.sessions[0].turn_busy);
        assert!(!snapshot.sessions[1].turn_busy);
        assert_eq!(snapshot.version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn health_payload_never_carries_session_workspace_details() {
        let snapshot = build_snapshot(
            vec![row("abc-web", 2)],
            1,
            2,
            PruneStats::default(),
            Instant::now(),
        );
        let payload = health_payload(&snapshot);
        assert_eq!(payload["live_sessions"], serde_json::json!(1));
        assert_eq!(payload["attached_clients"], serde_json::json!(2));
        assert!(payload.get("sessions").is_none());
        assert!(payload.get("cwd").is_none());
        assert!(payload["version"].is_string());
        assert!(payload["uptime_s"].is_number());
    }

    #[test]
    fn merge_persisted_is_bounded_and_skips_live_sessions() {
        let live: HashSet<String> = ["abc-web".to_string()].into_iter().collect();
        let persisted: Vec<(String, String)> = (0..MAX_PERSISTED_SESSIONS + 5)
            .map(|i| (format!("old-{i}"), format!("/tmp/ws-{i}")))
            .chain(std::iter::once((
                "abc-web".to_string(),
                "/tmp/live".to_string(),
            )))
            .collect();
        let mut rows = vec![row("abc-web", 1)];
        let merge = merge_persisted(&mut rows, persisted, &live);
        assert_eq!(merge.total, MAX_PERSISTED_SESSIONS + 6);
        assert_eq!(merge.hidden, 6);
        assert_eq!(rows.len(), MAX_PERSISTED_SESSIONS);
        assert_eq!(rows[0].session_id, "abc-web");
        assert_eq!(rows[0].cwd, "/tmp/ws");
        // The six oldest were dropped; the live row was not duplicated.
        assert_eq!(rows[1].session_id, "old-6");
        assert_eq!(rows.last().unwrap().session_id, "old-104");
        assert_eq!(rows[1].attached_clients, 0);
    }

    #[test]
    fn sessions_payload_reports_the_bound() {
        let snapshot = build_snapshot(
            vec![row("home", 1)],
            1,
            1,
            PruneStats::default(),
            Instant::now(),
        );
        let payload = sessions_payload(&snapshot, MAX_PERSISTED_SESSIONS + 1, 1);
        assert_eq!(payload["truncated"], serde_json::json!(true));
        assert_eq!(payload["persisted_total"], serde_json::json!(101));
        assert_eq!(payload["persisted_hidden"], serde_json::json!(1));
        assert_eq!(
            payload["sessions"][0]["session_id"],
            serde_json::json!("home")
        );
    }

    #[test]
    fn both_payloads_report_the_retention_counters() {
        // #805: the maintenance is observable, so a shrunken registry is an
        // explained registry rather than a mystery.
        let pruning = PruneStats {
            pruned_total: 3,
            last_batch: 1,
            last_prune_at: Some("2026-11-30T00:00:00+00:00".to_string()),
        };
        let snapshot = build_snapshot(vec![row("home", 1)], 1, 1, pruning, Instant::now());
        for payload in [health_payload(&snapshot), sessions_payload(&snapshot, 1, 0)] {
            assert_eq!(payload["pruned_total"], serde_json::json!(3));
            assert_eq!(
                payload["last_prune_at"],
                serde_json::json!("2026-11-30T00:00:00+00:00")
            );
        }
    }

    #[test]
    fn a_never_run_retention_pass_reports_null_not_a_fake_zero() {
        let snapshot = build_snapshot(
            vec![row("home", 1)],
            1,
            1,
            PruneStats::default(),
            Instant::now(),
        );
        let payload = sessions_payload(&snapshot, 1, 0);
        assert_eq!(payload["pruned_total"], serde_json::json!(0));
        assert_eq!(payload["last_prune_at"], serde_json::Value::Null);
    }

    #[test]
    fn sessions_payload_is_not_truncated_when_only_live_duplicates_were_dropped() {
        // persisted_total is over the cap, but every persisted entry is
        // represented by a live row, so nothing is hidden from the operator.
        let snapshot = build_snapshot(
            vec![row("home", 1)],
            1,
            1,
            PruneStats::default(),
            Instant::now(),
        );
        let payload = sessions_payload(&snapshot, MAX_PERSISTED_SESSIONS + 1, 0);
        assert_eq!(payload["truncated"], serde_json::json!(false));
        assert_eq!(payload["persisted_hidden"], serde_json::json!(0));
    }
}
