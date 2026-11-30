//! Read-only daemon/session snapshots: `sessionsList` and `health` (#776, #777).

use std::collections::HashSet;

use kervan_core::engine::session_snapshot;
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

/// Sample the daemon-wide health payload. Shared with the pre-handshake
/// recovery path so a wedged session handshake cannot block the answer.
pub(crate) async fn health_reply(shared: &SharedState) -> serde_json::Value {
    let snapshot =
        session_snapshot::sample(&shared.session_registry, shared.started_at, false).await;
    let mut payload = session_snapshot::health_payload(&snapshot);
    // The daemon-wide crash summary rides along: "did my daemon die, and of
    // what?" is the question `health` exists to answer, and it needs no
    // workspace detail, so it is safe pre-handshake (#807).
    kervan_core::engine::crash_report::extend_payload(&mut payload, &shared.crash_report);
    payload
}

pub(super) async fn scm_health(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let payload = health_reply(shared).await;
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard.send_response(id, payload).await;
}

pub(super) async fn scm_sessions_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let mut snapshot =
        session_snapshot::sample(&shared.session_registry, shared.started_at, true).await;
    let live_ids: HashSet<String> = snapshot
        .sessions
        .iter()
        .map(|row| row.session_id.clone())
        .collect();
    // The list loader was written but had no caller; this is it. Persisted
    // entries are merged last, bounded, and never override a live session.
    let persisted = shared.session_registry.list_persisted_sessions().await;
    let merge = session_snapshot::merge_persisted(&mut snapshot.sessions, persisted, &live_ids);
    let payload = session_snapshot::sessions_payload(&snapshot, merge.total, merge.hidden);
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard.send_response(id, payload).await;
}
