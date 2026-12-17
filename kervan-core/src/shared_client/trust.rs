//! Workspace trust IPC handlers (Phase 2).
//!
//! `trust.list` / `trust.add` / `trust.revoke` are reachable only through an
//! already-authenticated transport (local Unix socket, token-gated web
//! gateway) — there is no per-method credential beyond the transport, which
//! matches every other config-affecting RPC (`config.set`, `permissions.*`).
//! Grants and revokes always persist to the daemon's GLOBAL config path,
//! resolved once at startup (`--config` wins); repo-local config can never
//! self-grant (the `trust_gate` section is not in
//! `PROJECT_OVERRIDABLE_KEYS`).
//!
//! Every mutation refreshes the daemon's live `TrustGateConfig` from the
//! persisted file, so a `trust.add` via the web trust card unblocks the very
//! next `initialize` without a `config reload` round-trip, and each mutation
//! leaves a `trust.granted` / `trust.revoked` audit record on the fleet feed
//! carrying the surface label (`via="web"|"gateway"`).

use super::JSONRPC_APP_ERROR;
use kervan_core::ipc::protocol::JSONRPC_INVALID_PARAMS;
use std::path::Path;

use kervan_core::engine::trust::{self, TrustGrantVia, TrustScope, TrustedWorkspace};
use kervan_core::ipc::protocol::RequestId;

use super::{ScmFlow, WriterRef};
use crate::SharedState;

/// Parse the `scope` param. Least privilege: absent means `read-only`.
pub(crate) fn parse_trust_scope(scope: Option<&str>) -> Result<TrustScope, String> {
    match scope
        .unwrap_or("read-only")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "full" => Ok(TrustScope::Full),
        "read-only" | "readonly" | "ro" => Ok(TrustScope::ReadOnly),
        other => Err(format!(
            "Invalid trust scope '{other}': use \"full\" or \"read-only\""
        )),
    }
}

/// Parse the `via` audit label. Absent means `gateway` (an operator command
/// through a chat/CLI bridge); the web trust card sends `"web"`. The label
/// never affects the security decision.
pub(crate) fn parse_trust_via(via: Option<&str>) -> Result<TrustGrantVia, String> {
    match via
        .unwrap_or("gateway")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "web" => Ok(TrustGrantVia::Web),
        "gateway" => Ok(TrustGrantVia::Gateway),
        other => Err(format!(
            "Invalid trust via '{other}': use \"web\" or \"gateway\""
        )),
    }
}

/// Persist a grant to the global config and return the stored entry.
/// Canonicalization (git-toplevel binding) happens inside `build_entry`, so
/// nested paths and symlinks land on the same registry key as the gate uses.
pub(crate) fn apply_trust_add(
    config_path: &Path,
    path: &str,
    scope: TrustScope,
    via: TrustGrantVia,
) -> Result<TrustedWorkspace, String> {
    let entry = trust::build_entry(Path::new(path), scope, via);
    trust::upsert_entry_to(config_path, entry.clone()).map_err(|e| {
        format!(
            "trust.add: failed to persist grant to {}: {e}",
            config_path.display()
        )
    })?;
    Ok(entry)
}

/// Persist a revoke to the global config. `target` is a 64-hex digest or any
/// path spelling canonicalizing to the granted one. `Ok(None)` = no entry
/// matched (nothing was written).
pub(crate) fn apply_trust_revoke(
    config_path: &Path,
    target: &str,
) -> Result<Option<TrustedWorkspace>, String> {
    trust::revoke_from(config_path, target).map_err(|e| {
        format!(
            "trust.revoke: failed to persist revoke to {}: {e}",
            config_path.display()
        )
    })
}

/// Refresh the daemon's live `trust_gate` view from the just-written file so
/// the mutation is visible to the per-connection gate immediately.
///
/// Returns the fresh `TrustGateConfig` (a clone of what was just installed) so
/// the caller can hand it straight to [`crate::startup::reseed_skill_catalog`]
/// (#329) without re-reading the config under a second lock.
fn refresh_live_trust_gate(
    shared: &SharedState,
    config_path: &Path,
) -> kervan_core::engine::trust::TrustGateConfig {
    let fresh = kervan_core::config::load_config_from(config_path);
    let gate = fresh.trust_gate;
    shared
        .kervan_config
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .trust_gate = gate.clone();
    gate
}

pub(super) async fn scm_trust_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let cfg = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "enabled": cfg.trust_gate.enabled,
                    "workspaces": cfg.trust_gate.trusted_workspaces,
                }),
            )
            .await,
    );
}

pub(super) async fn scm_trust_add(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    path: String,
    scope: Option<String>,
    via: Option<String>,
) -> ScmFlow {
    let (scope, via) = match (
        parse_trust_scope(scope.as_deref()),
        parse_trust_via(via.as_deref()),
    ) {
        (Ok(s), Ok(v)) => (s, v),
        (Err(e), _) | (_, Err(e)) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, e)
                    .await,
            );
            return ScmFlow::Continue;
        }
    };
    // Grants persist to the file the daemon was started with (--config wins);
    // never re-resolve the env/default path here (#942 follow-up).
    let config_path = shared.config_path.clone();
    match apply_trust_add(&config_path, &path, scope, via) {
        Ok(entry) => {
            let fresh_gate = refresh_live_trust_gate(shared, &config_path);
            // #329: re-seed the live skill trust snapshot + catalog prompt so
            // the grant takes effect for skills too — a project-scope skill
            // that was hidden by the fail-closed gate becomes visible without
            // a restart.
            crate::startup::reseed_skill_catalog(shared, &fresh_gate).await;
            let enabled = shared
                .kervan_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .trust_gate
                .enabled;
            trust::emit_to(None, trust::granted_event(&entry, false));
            // Canonicalization falls back to the deepest existing ancestor,
            // so a typo'd path yields a well-formed entry that can never
            // match a live workspace — flag it instead of silently
            // polluting the registry.
            let warning = if !std::path::Path::new(&entry.canonical_path).exists() {
                Some(format!(
                    "canonical path '{}' does not exist on this host; the entry cannot match a live workspace until it does",
                    entry.canonical_path
                ))
            } else {
                None
            };
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard
                .send_response(
                    id,
                    serde_json::json!({
                        "success": true,
                        "entry": entry,
                        "enabled": enabled,
                        "warning": warning,
                        "hint": if enabled {
                            "workspace trusted; new sessions in this workspace are admitted now"
                        } else {
                            "workspace trusted; the gate is in shadow mode (trust_gate.enabled=false) so nothing is enforced"
                        },
                    }),
                )
                .await);
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard.send_error(Some(id), JSONRPC_APP_ERROR, e).await);
        }
    }
    ScmFlow::Continue
}

pub(super) async fn scm_trust_revoke(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    target: String,
) -> ScmFlow {
    // Same authority as trust.add: the daemon's startup config path.
    let config_path = shared.config_path.clone();
    match apply_trust_revoke(&config_path, &target) {
        Ok(removed) => {
            if let Some(ref entry) = removed {
                let fresh_gate = refresh_live_trust_gate(shared, &config_path);
                // #329: re-seed the live skill trust snapshot + catalog prompt
                // so a revoked workspace's project-scope skills drop out of
                // the catalog immediately (fail-closed: the next synthetic
                // system-prompt build no longer advertises them, and the live
                // SkillTool refuses them on the next call).
                crate::startup::reseed_skill_catalog(shared, &fresh_gate).await;
                trust::emit_to(None, trust::revoked_event(entry));
            }
            let enabled = shared
                .kervan_config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .trust_gate
                .enabled;
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "success": true,
                            "removed": removed,
                            "enabled": enabled,
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard.send_error(Some(id), JSONRPC_APP_ERROR, e).await);
        }
    }
    ScmFlow::Continue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_defaults_to_read_only_and_accepts_aliases() {
        assert_eq!(parse_trust_scope(None), Ok(TrustScope::ReadOnly));
        assert_eq!(parse_trust_scope(Some("full")), Ok(TrustScope::Full));
        assert_eq!(parse_trust_scope(Some(" FULL ")), Ok(TrustScope::Full));
        assert_eq!(parse_trust_scope(Some("ro")), Ok(TrustScope::ReadOnly));
        assert!(parse_trust_scope(Some("write")).is_err());
    }

    #[test]
    fn via_defaults_to_gateway_and_rejects_unknown_surfaces() {
        assert_eq!(parse_trust_via(None), Ok(TrustGrantVia::Gateway));
        assert_eq!(parse_trust_via(Some("web")), Ok(TrustGrantVia::Web));
        assert_eq!(parse_trust_via(Some("Gateway")), Ok(TrustGrantVia::Gateway));
        assert!(
            parse_trust_via(Some("cli")).is_err(),
            "IPC surface is not the CLI"
        );
    }

    #[test]
    fn apply_add_and_revoke_round_trip_and_refresh_is_hermetic() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.json");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();

        let entry = apply_trust_add(
            &cfg_path,
            ws.to_str().unwrap(),
            TrustScope::ReadOnly,
            TrustGrantVia::Web,
        )
        .expect("grant persists");
        assert_eq!(entry.via, TrustGrantVia::Web);
        let registry = kervan_core::config::load_config_from(&cfg_path)
            .trust_gate
            .trusted_workspaces;
        assert_eq!(
            trust::lookup(&registry, &ws),
            trust::TrustDecision::Trusted {
                scope: TrustScope::ReadOnly
            }
        );

        let removed = apply_trust_revoke(&cfg_path, ws.to_str().unwrap())
            .expect("revoke persists")
            .expect("entry removed");
        assert_eq!(removed.path_sha256, entry.path_sha256);
        assert!(apply_trust_revoke(&cfg_path, ws.to_str().unwrap())
            .unwrap()
            .is_none());
    }
}
