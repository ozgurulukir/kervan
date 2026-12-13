//! One daemon-wide sample shared by `sessionsList` (#776) and `health` (#777).
//!
//! Both RPCs call [`sample`]: `sessionsList` asks for per-session rows, the
//! pre-handshake `health` asks for aggregate counts only. Sampling once per
//! call keeps the two payloads from disagreeing about the same moment.

use std::collections::HashSet;
use std::time::Instant;

use serde::Serialize;

use super::process_stats::{sample_process_stats, ProcessStats};
use super::shared_session::{PruneStats, SessionRegistry, SharedSession};
use super::turn_progress::StallIncident;

/// Cap on persisted-only rows merged into `sessionsList`.
pub const MAX_PERSISTED_SESSIONS: usize = 100;

/// One row of the session list (#776, #803, #804).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionSnapshot {
    pub session_id: String,
    pub kind: String,
    pub cwd: String,
    pub model: String,
    pub attached_clients: usize,
    pub turn_busy: bool,
    pub last_active_at: String,
    pub turn_started_at: Option<String>,
    pub last_progress_at: Option<String>,
    pub turn_stalled: bool,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    pub cost_usd: Option<f64>,
    pub recent_tools: Vec<String>,
    pub current_tool: Option<String>,
    pub current_tool_elapsed_ms: Option<u64>,
    pub tool_overdue: bool,
}

/// Aggregate process/session stats (#777, #802, #803, #805).
#[derive(Clone, Debug, Serialize)]
pub struct DaemonSnapshot {
    pub uptime_s: u64,
    pub version: &'static str,
    pub live_sessions: usize,
    pub attached_clients: usize,
    pub pruned_total: u64,
    pub last_prune_at: Option<String>,
    pub stalled_sessions: usize,
    pub recent_stalls: Vec<StallIncident>,
    pub process: ProcessStats,
    pub schedulers: SchedulersSnapshot,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<SessionSnapshot>,
}

pub use super::session_snapshot_probes::{
    CronHealth, SchedulerProbes, SchedulersSnapshot, TaskHealth, TeamHealth, WakeHealth,
};

/// Derive the operator-facing session kind from the id the daemon itself constructs.
pub fn session_kind(session_id: &str) -> &'static str {
    if session_id == "home" {
        "home"
    } else if session_id.starts_with("team-") {
        "team_agent"
    } else if session_id.starts_with("cron-") {
        // Headless cron runner sessions (`startup.rs` stamps
        // `{label}-{uuid}`) — same classification telemetry origin
        // derivation uses (#1106).
        "cron"
    } else if session_id.starts_with("wake-") {
        "wake"
    } else if session_id.contains("fixture") {
        "fixture"
    } else if session_id.ends_with("-mesh-cli") {
        "mesh-cli"
    } else if session_id.ends_with("-web") {
        "web"
    } else if session_id.ends_with("-tui") {
        // Kept deliberately after the Ink TUI surface was removed
        // (#1081): sessions persisted under tui ids stay classified
        // as what they were, not silently reclassified as "user".
        "tui"
    } else {
        "user"
    }
}

/// Build the snapshot from already-sampled rows.
pub fn build_snapshot(
    sessions: Vec<SessionSnapshot>,
    live_sessions: usize,
    attached_clients: usize,
    pruning: PruneStats,
    started_at: Instant,
) -> DaemonSnapshot {
    build_snapshot_with(
        sessions,
        live_sessions,
        attached_clients,
        pruning,
        started_at,
        0,
        Vec::new(),
        sample_process_stats(),
        SchedulersSnapshot::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_snapshot_with(
    sessions: Vec<SessionSnapshot>,
    live_sessions: usize,
    attached_clients: usize,
    pruning: PruneStats,
    started_at: Instant,
    stalled_sessions: usize,
    recent_stalls: Vec<StallIncident>,
    process: ProcessStats,
    schedulers: SchedulersSnapshot,
) -> DaemonSnapshot {
    DaemonSnapshot {
        uptime_s: started_at.elapsed().as_secs(),
        version: env!("CARGO_PKG_VERSION"),
        live_sessions,
        attached_clients,
        pruned_total: pruning.pruned_total,
        last_prune_at: pruning.last_prune_at,
        stalled_sessions,
        recent_stalls,
        process,
        schedulers,
        sessions,
    }
}

/// Sample the registry once. `include_sessions = false` skips `engine_read()`
/// so a compaction cannot stall `health`, while still evaluating lock-free
/// turn progress and process stats (#777, #802, #803, #804). A newly recorded
/// stall still labels itself with a `try_engine_read()` model snapshot, which
/// never waits behind a wedged writer.
pub async fn sample(
    registry: &SessionRegistry,
    started_at: Instant,
    include_sessions: bool,
) -> DaemonSnapshot {
    sample_with_probes(
        registry,
        started_at,
        include_sessions,
        &SchedulerProbes::default(),
    )
    .await
}

/// [`sample`] plus the stateful-kit counters (#1105): the daemon paths
/// thread their kit handles in here so `health`/`sessionsList` answer
/// "are my schedules firing, wakes being rate-limited, tasks stuck?"
/// in the same payload. Probes run after the session rows are sampled;
/// each is a short read that never holds a lock across I/O (§3D).
pub async fn sample_with_probes(
    registry: &SessionRegistry,
    started_at: Instant,
    include_sessions: bool,
    probes: &SchedulerProbes,
) -> DaemonSnapshot {
    let live = registry.live_sessions().await;
    let pruning = registry.prune_stats().await;
    let threshold = registry.stall_threshold_secs();
    let live_sessions = live.len();
    let mut attached_clients = 0usize;
    let mut stalled_sessions = 0usize;
    let mut sessions = Vec::with_capacity(if include_sessions { live_sessions } else { 0 });

    for (id, session) in live {
        let clients = session.client_count().await;
        attached_clients += clients;
        if include_sessions {
            let row = sample_session(&id, &session, clients, threshold, registry).await;
            if row.turn_stalled {
                stalled_sessions += 1;
            }
            sessions.push(row);
        } else {
            let (view, newly_stalled) = session.evaluate_progress(threshold).await;
            if view.turn_stalled {
                stalled_sessions += 1;
            }
            if let Some(secs) = newly_stalled {
                crate::log_lifecycle!(
                    warn,
                    session_id = %id,
                    stalled_secs = secs,
                    "Turn progress stalled past threshold"
                );
                let model = session
                    .try_engine_read()
                    .map(|engine| engine.get_model().to_string())
                    .unwrap_or_default();
                registry.record_stall(&id, secs, &model);
            }
        }
    }

    let schedulers = probes.sample().await;
    build_snapshot_with(
        sessions,
        live_sessions,
        attached_clients,
        pruning,
        started_at,
        stalled_sessions,
        registry.recent_stalls(),
        sample_process_stats(),
        schedulers,
    )
}

async fn sample_session(
    id: &str,
    session: &SharedSession,
    attached_clients: usize,
    threshold_secs: u64,
    registry: &SessionRegistry,
) -> SessionSnapshot {
    let (cwd, model) = {
        let engine = session.engine_read().await;
        (
            engine.get_cwd().to_string_lossy().to_string(),
            engine.get_model().to_string(),
        )
    };
    let turn_busy = session.has_active_submitter().await;
    let last_active_at = session.last_active().await;
    let (view, newly_stalled) = session
        .evaluate_progress_for_busy(turn_busy, threshold_secs)
        .await;
    if let Some(secs) = newly_stalled {
        crate::log_lifecycle!(
            warn,
            session_id = %id,
            stalled_secs = secs,
            "Turn progress stalled past threshold"
        );
        registry.record_stall(id, secs, &model);
    }
    SessionSnapshot {
        session_id: id.to_string(),
        kind: session_kind(id).to_string(),
        cwd,
        model,
        attached_clients,
        turn_busy,
        last_active_at,
        turn_started_at: view.turn_started_at,
        last_progress_at: view.last_progress_at,
        turn_stalled: view.turn_stalled,
        tokens_in: Some(view.tokens_in),
        tokens_out: Some(view.tokens_out),
        cost_usd: Some(view.cost_usd),
        recent_tools: view.recent_tools,
        current_tool: view.current_tool,
        current_tool_elapsed_ms: view.current_tool_elapsed_ms,
        tool_overdue: view.tool_overdue,
    }
}

/// Outcome of merging the persisted index into the live rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistedMerge {
    pub total: usize,
    pub hidden: usize,
}

/// Append persisted-only rows from the bounded tail of `persisted`.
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
            turn_started_at: None,
            last_progress_at: None,
            turn_stalled: false,
            tokens_in: None,
            tokens_out: None,
            cost_usd: None,
            recent_tools: Vec::new(),
            current_tool: None,
            current_tool_elapsed_ms: None,
            tool_overdue: false,
        });
        represented += 1;
    }
    PersistedMerge {
        total,
        hidden: total - represented,
    }
}

/// `health` reply: daemon-wide counts, process stats, and stall ring (no `cwd`).
pub fn health_payload(snapshot: &DaemonSnapshot) -> serde_json::Value {
    serde_json::json!({
        "uptime_s": snapshot.uptime_s,
        "version": snapshot.version,
        "live_sessions": snapshot.live_sessions,
        "attached_clients": snapshot.attached_clients,
        "pruned_total": snapshot.pruned_total,
        "last_prune_at": snapshot.last_prune_at,
        "stalled_sessions": snapshot.stalled_sessions,
        "recent_stalls": snapshot.recent_stalls,
        "process": snapshot.process,
        "schedulers": snapshot.schedulers,
    })
}

/// `sessionsList` reply: sampled rows, bounded persisted merge, and daemon stats.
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
        "stalled_sessions": snapshot.stalled_sessions,
        "recent_stalls": snapshot.recent_stalls,
        "process": snapshot.process,
        "schedulers": snapshot.schedulers,
    })
}

#[cfg(test)]
#[path = "session_snapshot_tests.rs"]
mod tests;
