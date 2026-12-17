//! Read-only daemon/session snapshots: `sessionsList` and `health` (#776, #777).

use std::collections::HashSet;

use kervan_core::engine::session_snapshot;
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

/// Sample non-blocking per-session models for pre-handshake `health` (#925).
async fn sample_session_models(shared: &SharedState) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for (session_id, sess) in shared.session_registry.live_sessions().await {
        let Some(engine) = sess.try_engine_read() else {
            continue;
        };
        let model = engine.get_model().to_string();
        drop(engine);
        let turn_busy = sess.has_active_submitter().await;
        rows.push(serde_json::json!({
            "session_id": session_id,
            "kind": session_snapshot::session_kind(&session_id),
            "model": model,
            "turn_busy": turn_busy,
        }));
    }
    rows.sort_by(|a, b| a["session_id"].as_str().cmp(&b["session_id"].as_str()));
    rows
}

/// Sample the daemon-wide health payload. Shared with the pre-handshake
/// recovery path so a wedged session handshake cannot block the answer.
/// Kit handles backing the `schedulers` health block (#1105): cron and
/// wake ride the headless kit; tasks and teams are SharedState fields.
fn scheduler_probes(shared: &SharedState) -> session_snapshot::SchedulerProbes {
    session_snapshot::SchedulerProbes {
        cron: shared.headless_kit.cron.clone(),
        wake: shared.headless_kit.wake.clone(),
        tasks: Some(std::sync::Arc::clone(&shared.task_manager)),
        teams: Some(std::sync::Arc::clone(&shared.team_executor)),
    }
}

pub(crate) async fn health_reply(shared: &SharedState) -> serde_json::Value {
    let snapshot = session_snapshot::sample_with_probes(
        &shared.session_registry,
        shared.started_at,
        false,
        &scheduler_probes(shared),
    )
    .await;
    let mut payload = build_health_payload(&snapshot, &shared.crash_report).await;
    // Global (not per-session) and pre-handshake safe: lets `doctor` compare
    // the file it reads with the file the daemon actually uses (#942 follow-up).
    payload["config_path"] = serde_json::Value::String(shared.config_path.display().to_string());
    let session_models = sample_session_models(shared).await;
    if !session_models.is_empty() {
        payload["session_models"] = serde_json::Value::Array(session_models);
    }
    payload
}

async fn build_health_payload(
    snapshot: &session_snapshot::DaemonSnapshot,
    fallback: &kervan_core::engine::crash_report::CrashReport,
) -> serde_json::Value {
    build_health_payload_with(snapshot, fallback, kervan_core::engine::crash_report::scan).await
}

async fn build_health_payload_with<F>(
    snapshot: &session_snapshot::DaemonSnapshot,
    fallback: &kervan_core::engine::crash_report::CrashReport,
    scan_fn: F,
) -> serde_json::Value
where
    F: FnOnce() -> kervan_core::engine::crash_report::CrashReport + Send + 'static,
{
    let mut payload = session_snapshot::health_payload(snapshot);
    // Re-scan on demand so a crash from a sibling one-shot process during a
    // long daemon uptime is visible without restarting (#819). Boot-only
    // announcement/marking remains in `startup.rs`.
    let report = tokio::task::spawn_blocking(scan_fn)
        .await
        .unwrap_or_else(|_| fallback.clone());
    kervan_core::engine::crash_report::extend_payload(&mut payload, &report);
    kervan_core::engine::log_sink::extend_payload(&mut payload).await;
    payload
}

pub(super) async fn scm_health(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let payload = health_reply(shared).await;
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, payload).await);
}

pub(super) async fn scm_sessions_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let mut snapshot = session_snapshot::sample_with_probes(
        &shared.session_registry,
        shared.started_at,
        true,
        &scheduler_probes(shared),
    )
    .await;
    let live_ids: HashSet<String> = snapshot
        .sessions
        .iter()
        .map(|row| row.session_id.clone())
        .collect();
    // The list loader was written but had no caller; this is it. Persisted
    // entries are merged last, bounded, and never override a live session.
    let persisted = shared.session_registry.list_persisted_sessions().await;
    let merge = session_snapshot::merge_persisted(&mut snapshot.sessions, persisted, &live_ids);
    let mut payload = session_snapshot::sessions_payload(&snapshot, merge.total, merge.hidden);
    kervan_core::engine::log_sink::extend_payload(&mut payload).await;
    let mut conn_guard = writer.lock().await;
    super::log_send(conn_guard.send_response(id, payload).await);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kervan_core::engine::crash_report::{scan_dir, CrashReport};
    use kervan_core::engine::shared_session::PruneStats;

    #[tokio::test]
    async fn health_payload_rescans_crash_directory_on_demand() {
        let dir = tempfile::tempdir().expect("tempdir");
        let crash_dir = dir.path().join("crash");
        let snapshot = session_snapshot::build_snapshot(
            Vec::new(),
            0,
            0,
            PruneStats::default(),
            std::time::Instant::now(),
        );
        let initial_dir = crash_dir.clone();
        let initial = build_health_payload_with(&snapshot, &CrashReport::default(), move || {
            scan_dir(&initial_dir)
        })
        .await;
        assert_eq!(initial["last_crash"], serde_json::Value::Null);
        assert_eq!(initial["crash_artifacts"], serde_json::json!(0));

        std::fs::create_dir_all(&crash_dir).unwrap();
        std::fs::write(
            crash_dir.join("20261201T120000.000Z-7777.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": "2026.11.7",
                "pid": 7777,
                "timestamp": "2026-12-01T12:00:00Z",
                "message": "one-shot crash while daemon is running"
            }))
            .unwrap(),
        )
        .unwrap();

        let rescan_dir = crash_dir.clone();
        let after = build_health_payload_with(&snapshot, &CrashReport::default(), move || {
            scan_dir(&rescan_dir)
        })
        .await;
        assert_eq!(after["last_crash"]["pid"], serde_json::json!(7777));
        assert_eq!(after["crash_artifacts"], serde_json::json!(1));
    }
}
