// Team workspace trust gate (split from team.rs).
use super::*;

/// Per-spawn workspace trust gate (Phase 2). Shadow mode is a no-op; the
/// daemon-internal `home` workspace is exempt because its cwd is substituted
/// by the daemon, so no client path reaches it unevaluated. Enforced+untrusted
/// refuses the spawn with `workspace_untrusted`; enforced+trusted stamps the
/// scope seed onto the team executor's sub-agent bridges.
///
/// SCOPE BOUNDARY (honest limits): this gate covers the LOCAL IPC spawn and
/// run surfaces (teamSpawn / teamSpawnAndRun / teamExecute). Mesh REMOTE
/// dispatch is governed by the tenant boundary only in this phase
/// (`RemoteNodeCapability::allows_project` + worktree containment); the
/// inbound `subagent_task` path bypasses both the spawn gate and
/// `execute_tool_with_permission`, so a trusted read-only scope is NOT
/// enforced there yet — closing that consult is a Phase 3 roadmap item.
pub(crate) fn gate_team_spawn_workspace(
    shared: &SharedState,
    target_cwd: &std::path::Path,
) -> Result<engine::trust::TrustScopeStatus, (String, serde_json::Value)> {
    let trust_gate = shared
        .kervan_config
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .trust_gate
        .clone();
    gate_team_target(&trust_gate, target_cwd, &crate::startup::home_directory())
}

/// The pure decision behind [`gate_team_spawn_workspace`], split out so the
/// gating rules are testable without a live `SharedState`.
pub(crate) fn gate_team_target(
    trust_gate: &engine::trust::TrustGateConfig,
    target_cwd: &std::path::Path,
    home: &std::path::Path,
) -> Result<engine::trust::TrustScopeStatus, (String, serde_json::Value)> {
    if target_cwd == home {
        return Ok(engine::trust::TrustScopeStatus::Unchecked);
    }
    let verdict = crate::trust_gate::gate_client_workspace(trust_gate, target_cwd);
    match verdict.blocked {
        Some(ref message) => Err((
            message.clone(),
            verdict
                .error_data()
                .unwrap_or_else(|| serde_json::json!({})),
        )),
        None => Ok(verdict.scope),
    }
}
