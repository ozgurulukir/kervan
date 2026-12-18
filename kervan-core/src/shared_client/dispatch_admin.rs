// Telemetry, permissions, trust and evolution RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_admin(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
) -> Option<ScmFlow> {
    match method {
        // ── Telemetry handlers ──
        ClientMethod::TelemetryStats { since } => {
            let _ = scm_telemetry_stats(shared, writer, id, since).await;
        }
        ClientMethod::TelemetryTrends { days } => {
            let _ = scm_telemetry_trends(shared, writer, id, days).await;
        }
        ClientMethod::TelemetryExport { format } => {
            let _ = scm_telemetry_export(shared, writer, id, format).await;
        }
        ClientMethod::TelemetryEvents(p) => {
            let _ = scm_telemetry_events(shared, writer, id, p.count, p.cursor, p.since).await;
        }
        ClientMethod::TelemetrySetEnabled { enabled } => {
            scm_telemetry_set_enabled(shared, writer, id, enabled).await;
        }

        // ── Permission Gate handlers ──
        ClientMethod::PermissionStatus => {
            scm_permission_status(shared, writer, id).await;
        }
        ClientMethod::PermissionGrant {
            tool,
            action,
            target,
            permanent,
        } => {
            scm_permission_grant(shared, writer, id, tool, action, target, permanent).await;
        }
        ClientMethod::PermissionRevoke {
            tool,
            action: _action,
            target,
        } => {
            scm_permission_revoke(shared, writer, id, tool, target).await;
        }

        // ── Permission Manager handlers (rule-based) ──
        ClientMethod::PermissionsInfo => {
            scm_permissions_info(shared, writer, id).await;
        }
        ClientMethod::PermissionsAddRule {
            category,
            tool_name,
            rule_content,
        } => {
            scm_permissions_add_rule(shared, writer, id, category, tool_name, rule_content).await;
        }
        ClientMethod::PermissionsRemoveRule {
            category,
            tool_name,
            rule_content,
        } => {
            scm_permissions_remove_rule(shared, writer, id, category, tool_name, rule_content)
                .await;
        }
        ClientMethod::PermissionsSetMode { mode } => {
            scm_permissions_set_mode(shared, writer, id, mode).await;
        }

        ClientMethod::PermissionsSetAutoAllow { channel, enabled } => {
            scm_permissions_set_auto_allow(shared, writer, id, channel, enabled).await;
        }

        ClientMethod::PermissionsSetAskTimeout { seconds } => {
            scm_permissions_set_ask_timeout(shared, writer, id, seconds).await;
        }

        ClientMethod::PermissionsSetPersistGrants { enabled } => {
            scm_permissions_set_persist_grants(shared, writer, id, enabled).await;
        }

        // ── Workspace Trust handlers (Phase 2) ──
        ClientMethod::TrustList => {
            scm_trust_list(shared, writer, id).await;
        }
        ClientMethod::TrustAdd { path, scope, via } => {
            scm_trust_add(shared, writer, id, path, scope, via).await;
        }
        ClientMethod::TrustRevoke { target } => {
            scm_trust_revoke(shared, writer, id, target).await;
        }

        ClientMethod::EvolutionRateTrajectory {
            rating,
            session_id: s,
        } => {
            scm_rate_trajectory(shared, writer, id, rating, s, session_id).await;
        }
        ClientMethod::EvolutionCandidates { limit } => {
            scm_evolution_candidates(shared, writer, id, limit).await;
        }
        ClientMethod::EvolutionStats => {
            scm_evolution_stats(shared, writer, id).await;
        }
        ClientMethod::EvolutionExport { path } => {
            scm_evolution_export(shared, work_cwd, writer, id, path).await;
        }

        _ => {}
    }
    None
}
