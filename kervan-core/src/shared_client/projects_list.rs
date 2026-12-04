//! `projectsList`: the registry as the wire wants it (#788).

use kervan_core::engine::team::types::TeamStatus;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::utils::fs::STAT_BUDGET;

use super::super::WriterRef;
use crate::{cwd_hash, SharedState};

/// The wire label for a workspace's trust state (#868).
fn trust_scope_label(
    gate: &kervan_core::engine::trust::TrustGateConfig,
    cwd: &str,
) -> &'static str {
    match kervan_core::engine::trust::lookup(&gate.trusted_workspaces, std::path::Path::new(cwd)) {
        kervan_core::engine::trust::TrustDecision::Trusted { scope } => match scope {
            kervan_core::engine::trust::TrustScope::Full => "full",
            kervan_core::engine::trust::TrustScope::ReadOnly => "read-only",
        },
        kervan_core::engine::trust::TrustDecision::Untrusted { .. } => "none",
    }
}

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
    let trust_gate = shared.kervan_config.read().unwrap().trust_gate.clone();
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
            // Surface the step that gates creation before it refuses (#868).
            // "none" is not "enabled: false": it means no registry entry, which
            // matters because the gate is what `/projects new` checks.
            v["trust_scope"] = serde_json::json!(trust_scope_label(&trust_gate, &p.cwd));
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

#[cfg(test)]
mod tests {
    use super::*;
    use kervan_core::engine::trust::{build_entry, TrustGrantVia, TrustScope};

    #[test]
    fn trust_scope_label_names_the_step_that_gates_creation() {
        let dir = tempfile::tempdir().unwrap();
        let gate = kervan_core::engine::trust::TrustGateConfig::default();
        let cwd = dir.path().to_string_lossy().to_string();
        assert_eq!(trust_scope_label(&gate, &cwd), "none");

        let mut gate = gate;
        gate.trusted_workspaces.push(build_entry(
            dir.path(),
            TrustScope::Full,
            TrustGrantVia::Config,
        ));
        assert_eq!(trust_scope_label(&gate, &cwd), "full");

        gate.trusted_workspaces[0].scope = TrustScope::ReadOnly;
        assert_eq!(trust_scope_label(&gate, &cwd), "read-only");
    }
}
