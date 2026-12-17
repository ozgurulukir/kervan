//! `projectsList`: the registry as the wire wants it (#788).

use kervan_core::engine::team::types::TeamStatus;
use kervan_core::engine::trust::{TrustGateConfig, TrustedWorkspace};
use kervan_core::ipc::protocol::RequestId;
use kervan_core::utils::fs::STAT_BUDGET;
use std::collections::HashMap;

use super::super::WriterRef;
use crate::{cwd_hash, SharedState};

/// The registry entry that matches `cwd`, if any (#885).
///
/// Tries the exact path (digest or stored canonical) first, then falls back to a
/// single `canonicalize` for a cwd that did not arrive canonical. Shared by the
/// collection pass and the label so both agree on "which entry this row is".
fn matched_entry<'a>(gate: &'a TrustGateConfig, cwd: &str) -> Option<&'a TrustedWorkspace> {
    use kervan_core::engine::trust::{path_sha256, TRUST_MODEL_VERSION};
    let path = std::path::Path::new(cwd);
    gate.trusted_workspaces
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
        })
}

/// The wire label for a workspace's **effective** trust scope (#868, #887, #885).
///
/// One fact per row: the scope this workspace will be given. Not the admission
/// decision (that is `check_client_workspace`, which re-runs the full gate), but
/// total enough that a surface never has to compose it with a second field.
///
/// With the gate disabled — `TrustGateConfig::default()`, "phase 1 ships the
/// engine in shadow mode" — nothing is enforced and `PermissionBridge` is
/// seeded `Unchecked`, so **no entry is applied** and every row's scope is the
/// same: `"off"`. Reporting `"none"` there was #887: the sidebar painted a red
/// `no trust` on every row of a default install while nothing was refused.
///
/// For an enforcing gate the label matches the stored canonical path/hash **and**
/// keeps the entry's recorded `origin` honest: an entry whose recorded remote no
/// longer matches the workspace's current one is reported `"none"` — the same
/// `RemoteChanged` verdict the admission gate reaches — instead of a scope the
/// gate would refuse (#885). A repo **move** still yields `"none"` because no
/// entry matches the new path. The remote probe is a **batched, off-loop** call
/// (`GitRemoteCache`), run only for entries that recorded a remote; the label
/// itself is a plain map lookup. It is still not the admission decision:
/// `check_client_workspace` re-runs `lookup`.
fn trust_scope_label_for_entry(
    gate: &TrustGateConfig,
    entry: Option<&TrustedWorkspace>,
    remotes: &HashMap<String, Option<String>>,
) -> &'static str {
    use kervan_core::engine::trust::TrustScope;
    if !gate.enabled {
        return "off";
    }
    let Some(entry) = entry else {
        return "none";
    };
    if let Some(expected) = entry.git_remote.as_deref() {
        if remotes
            .get(&entry.canonical_path)
            .and_then(|v| v.as_deref())
            != Some(expected)
        {
            return "none";
        }
    }
    match entry.scope {
        TrustScope::Full => "full",
        TrustScope::ReadOnly => "read-only",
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
    let trust_gate = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .trust_gate
        .clone();
    let exists = shared
        .cwd_exists
        .cwd_exists_many(
            projects.iter().map(|p| p.cwd.clone()).collect(),
            STAT_BUDGET,
        )
        .await;

    // Compute `matched_entry` once per project when the gate is enforcing so
    // non-exact-sha rows never pay `std::fs::canonicalize` twice (#898).
    let matched_entries: Vec<Option<&TrustedWorkspace>> = if trust_gate.enabled {
        projects
            .iter()
            .map(|p| matched_entry(&trust_gate, &p.cwd))
            .collect()
    } else {
        vec![None; projects.len()]
    };
    let remote_paths: Vec<String> = matched_entries
        .iter()
        .flatten()
        .filter(|e| e.git_remote.is_some())
        .map(|e| e.canonical_path.clone())
        .collect();
    let remotes = shared
        .remote_fingerprints
        .current_remotes(remote_paths)
        .await;

    let enriched: Vec<serde_json::Value> = projects
        .iter()
        .zip(exists)
        .zip(matched_entries)
        .filter_map(|((p, exists), entry)| {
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
            let mut v = match serde_json::to_value(p) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(cwd = %p.cwd, error = %e, "skipping project row: serialization failed");
                    return None;
                }
            };
            v["session_id"] = serde_json::json!(cwd_hash(&p.cwd));
            v["active_teams"] = serde_json::json!(active_teams);
            // Surface the step that gates creation before it refuses (#868).
            // "none" is not "enabled: false": it means no registry entry, which
            // matters because the gate is what `/projects new` checks.
            v["trust_scope"] = serde_json::json!(trust_scope_label_for_entry(&trust_gate, entry, &remotes));
            if let Some(exists) = exists {
                v["exists"] = serde_json::json!(exists);
            }
            Some(v)
        })
        .collect();

    let count = enriched.len();
    let mut conn_guard = writer.lock().await;
    super::super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({"projects": enriched, "count": count}),
            )
            .await,
    );
}

#[cfg(test)]
#[path = "projects_list_tests.rs"]
mod tests;
