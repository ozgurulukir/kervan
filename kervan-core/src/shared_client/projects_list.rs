//! `projectsList`: the registry as the wire wants it (#788).

use kervan_core::engine::team::types::TeamStatus;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::utils::fs::STAT_BUDGET;

use super::super::WriterRef;
use crate::{cwd_hash, SharedState};

/// One registry entry, as the wire wants it.
///
/// The stored fields plus three derived ones: the session key the client tab model
/// keys on, the teams running in that cwd, and **whether the daemon can open it** —
/// the only fact here that comes from the filesystem rather than the registry, and
/// the one that lets a surface say "this one cannot be opened" before the click
/// instead of after the refusal.
///
/// The stats go through one bounded, short-TTL batch on the shared
/// [`CwdExistsCache`](kervan_core::utils::fs::CwdExistsCache), because this handler
/// is awaited inline in the shared-client message loop: a walk over a dead network
/// mount must cost neither the connection's other RPCs nor more than one blocked
/// thread daemon-wide, and a burst of tab restores must reuse one answer.
///
/// `exists` is **omitted** for an entry the batch could not answer for. That is not
/// a fourth meaning: the field's contract is `Option<bool>` (`ts-ipc/protocol/`
/// `projects.ts`), where absent means "openable, I was not told otherwise".
pub(in crate::shared_client) async fn scm_projects_list(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let projects = shared.project_registry.list().await;
    let all_teams = shared.team_executor.list_teams().await;
    let exists = shared
        .cwd_exists
        .cwd_exists_many(
            projects.iter().map(|p| p.cwd.clone()).collect(),
            STAT_BUDGET,
        )
        .await;

    let enriched: Vec<serde_json::Value> = projects
        .iter()
        .zip(exists)
        .map(|(p, exists)| {
            let active_teams: Vec<_> = all_teams
                .iter()
                .filter(|t| {
                    t.status == TeamStatus::Running
                        && t.cwd
                            .as_ref()
                            .map(|c| std::path::Path::new(c) == std::path::Path::new(&p.cwd))
                            .unwrap_or(false)
                })
                .map(|t| {
                    serde_json::json!({
                        "id": t.id,
                        "task": t.task,
                        "mode": t.mode.to_string(),
                        "agent_count": t.agents.len(),
                    })
                })
                .collect();
            let mut v = serde_json::to_value(p).unwrap_or_default();
            v["session_id"] = serde_json::json!(cwd_hash(&p.cwd));
            v["active_teams"] = serde_json::json!(active_teams);
            if let Some(exists) = exists {
                v["exists"] = serde_json::json!(exists);
            }
            v
        })
        .collect();

    let count = enriched.len();
    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_response(
            id,
            serde_json::json!({"projects": enriched, "count": count}),
        )
        .await;
}
