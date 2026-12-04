//! `projectsList`: the registry as the wire wants it (#788).

use kervan_core::engine::team::types::TeamStatus;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::utils::fs::STAT_BUDGET;

use super::super::WriterRef;
use crate::{cwd_hash, SharedState};

/// The wire label for a workspace's **effective** trust scope (#868, #887).
///
/// One fact per row: the scope this workspace will be given. Not the admission
/// decision (that is `check_client_workspace`, which runs the full gate), but
/// total enough that a surface never has to compose it with a second field.
///
/// With the gate disabled — `TrustGateConfig::default()`, "phase 1 ships the
/// engine in shadow mode" — nothing is enforced and `PermissionBridge` is
/// seeded `Unchecked`, so **no entry is applied** and every row's scope is the
/// same: `"off"`. Reporting `"none"` there was #887: the sidebar painted a red
/// `no trust` on every row of a default install while nothing was refused.
///
/// The label matches the stored canonical path/hash without the remote/moved
/// probes and `git remote` spawn that `trust::lookup` performs: a sidebar
/// refresh must not shell out once per project.
fn trust_scope_label(
    gate: &kervan_core::engine::trust::TrustGateConfig,
    cwd: &str,
) -> &'static str {
    use kervan_core::engine::trust::{path_sha256, TrustScope, TRUST_MODEL_VERSION};
    if !gate.enabled {
        // Nothing reads the registry while shadowing, so skip the hashing and
        // the `canonicalize` syscall this would otherwise cost per row.
        return "off";
    }
    let path = std::path::Path::new(cwd);
    let entry = gate
        .trusted_workspaces
        .iter()
        .find(|e| {
            e.trust_model_version == TRUST_MODEL_VERSION
                && (e.path_sha256 == path_sha256(path)
                    || std::path::Path::new(&e.canonical_path) == path)
        })
        .or_else(|| {
            let canonical = std::fs::canonicalize(path).ok()?;
            let sha = path_sha256(&canonical);
            gate.trusted_workspaces
                .iter()
                .find(|e| e.trust_model_version == TRUST_MODEL_VERSION && e.path_sha256 == sha)
        });
    match entry.map(|e| e.scope) {
        Some(TrustScope::Full) => "full",
        Some(TrustScope::ReadOnly) => "read-only",
        None => "none",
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
        let cwd = dir.path().to_string_lossy().to_string();
        let mut gate = kervan_core::engine::trust::TrustGateConfig {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(trust_scope_label(&gate, &cwd), "none");

        gate.trusted_workspaces.push(build_entry(
            dir.path(),
            TrustScope::Full,
            TrustGrantVia::Config,
        ));
        assert_eq!(trust_scope_label(&gate, &cwd), "full");

        gate.trusted_workspaces[0].scope = TrustScope::ReadOnly;
        assert_eq!(trust_scope_label(&gate, &cwd), "read-only");
    }

    /// #887: the sidebar's false alarm. A default install is shadow mode, where
    /// nothing is enforced and no entry is applied, so every row is `"off"` —
    /// not the `"none"` that the panel painted red on a workspace we could use.
    #[test]
    fn a_shadow_mode_gate_reports_off_for_every_row() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().to_string();
        let mut shadow = kervan_core::engine::trust::TrustGateConfig::default();
        assert!(!shadow.enabled, "shadow mode is the shipped default");
        assert_eq!(trust_scope_label(&shadow, &cwd), "off");

        // Even a registered entry is `"off"`: while shadowing, `gate()` returns
        // `ShadowPass` before the registry and the bridge is seeded `Unchecked`,
        // so the entry grants nothing and the badge must not imply it does.
        shadow.trusted_workspaces.push(build_entry(
            dir.path(),
            TrustScope::Full,
            TrustGrantVia::Config,
        ));
        assert_eq!(trust_scope_label(&shadow, &cwd), "off");
        assert!(matches!(
            kervan_core::engine::trust::gate(&shadow, dir.path(), false, true),
            kervan_core::engine::trust::GateOutcome::ShadowPass { .. }
        ));

        // Same registry, enforcement on: the entry is real, and its absence is a
        // refusal — the two states the label has to keep apart.
        let enforcing = kervan_core::engine::trust::TrustGateConfig {
            enabled: true,
            ..shadow
        };
        assert_eq!(trust_scope_label(&enforcing, &cwd), "full");
        let untrusted = kervan_core::engine::trust::TrustGateConfig {
            enabled: true,
            ..Default::default()
        };
        assert_eq!(trust_scope_label(&untrusted, &cwd), "none");
    }
}
