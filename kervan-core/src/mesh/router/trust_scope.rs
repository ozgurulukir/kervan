// Inbound trust-scope validation for remote sub-agent execution (#1394).
//
// The originating workspace trust scope rides the `subagent_task` wire
// payload, but the wire is untrusted: only a pinned peer whose authenticated
// tier and project authorization pass the inbound gates may have its claim
// honored, and a missing field must never silently become `Unchecked` (which
// would leave the worker bridge without read-only enforcement).

use super::MIN_INBOUND_EXECUTION_TIER;
use crate::engine::trust::{TrustScope, TrustScopeStatus};
use crate::mesh::peers::MeshPeer;

/// Resolve the trust scope the worker bridge may enforce for one inbound
/// `subagent_task` request, given the Noise-authenticated pinned peer record.
///
/// - Tier below [`MIN_INBOUND_EXECUTION_TIER`] or a project not authorized by
///   `MeshPeer::allows_project` ⇒ refused (defense in depth alongside
///   `gate_inbound_execution`).
/// - Missing or `null` `trust_scope` ⇒ `Trusted(ReadOnly)`: older dispatchers
///   get the restrictive default, never an unchecked mutating grant.
/// - Present but not one of the exact wire spellings ⇒ refused (fail closed,
///   never coerce a malformed claim into `Unchecked`).
/// - Valid claim ⇒ honored; only Director/Admin peers can reach this function
///   with a passing tier gate, so lower tiers cannot claim any scope.
pub(super) fn resolve_inbound_trust_scope(
    input: &serde_json::Value,
    peer: &MeshPeer,
) -> Result<TrustScopeStatus, String> {
    if peer.trust_tier.rank() < MIN_INBOUND_EXECUTION_TIER.rank() {
        return Err(format!(
            "trust tier '{}' is below the '{}' minimum for remote sub-agent trust scope",
            peer.trust_tier, MIN_INBOUND_EXECUTION_TIER
        ));
    }
    let project = input
        .get("project_slug")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if project.is_empty() || !peer.allows_project(project) {
        return Err(format!(
            "peer '{}' is not authorized for project '{project}' (tenant boundary, fail-closed)",
            peer.alias
        ));
    }
    match input.get("trust_scope") {
        None | Some(serde_json::Value::Null) => Ok(TrustScopeStatus::Trusted(TrustScope::ReadOnly)),
        Some(serde_json::Value::String(raw)) => {
            TrustScopeStatus::from_wire_str(raw).ok_or_else(|| {
                format!("invalid 'trust_scope' value '{raw}' for subagent_task; refusing remote execution")
            })
        }
        Some(other) => Err(format!(
            "invalid 'trust_scope' value {other} for subagent_task; refusing remote execution"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::peers::TrustTier;

    fn peer(tier: TrustTier, projects: &[&str]) -> MeshPeer {
        MeshPeer {
            node_id: "node".to_string(),
            node_urn: "urn:kervan:node:peer".to_string(),
            alias: "peer".to_string(),
            public_key_base64: String::new(),
            trust_tier: tier,
            endpoints: Vec::new(),
            first_seen_at: 0,
            last_seen_at: 0,
            pinned_at: 0,
            allowed_projects: projects.iter().map(|s| s.to_string()).collect(),
            last_seen_seq: 0,
        }
    }

    fn input(scope: Option<serde_json::Value>) -> serde_json::Value {
        let mut value = serde_json::json!({ "project_slug": "proj-x" });
        if let Some(scope) = scope {
            value["trust_scope"] = scope;
        }
        value
    }

    #[test]
    fn inbound_trust_scope_honors_valid_claims_from_authorized_peers() {
        let director = peer(TrustTier::Director, &["proj-x"]);
        for (wire, expected) in [
            ("read-only", TrustScopeStatus::Trusted(TrustScope::ReadOnly)),
            ("full", TrustScopeStatus::Trusted(TrustScope::Full)),
            ("unchecked", TrustScopeStatus::Unchecked),
        ] {
            assert_eq!(
                resolve_inbound_trust_scope(&input(Some(serde_json::json!(wire))), &director),
                Ok(expected),
                "wire spelling '{wire}'"
            );
        }
    }

    #[test]
    fn inbound_trust_scope_absent_or_null_clamps_to_read_only() {
        let director = peer(TrustTier::Director, &["*"]);
        assert_eq!(
            resolve_inbound_trust_scope(&input(None), &director),
            Ok(TrustScopeStatus::Trusted(TrustScope::ReadOnly))
        );
        assert_eq!(
            resolve_inbound_trust_scope(&input(Some(serde_json::Value::Null)), &director),
            Ok(TrustScopeStatus::Trusted(TrustScope::ReadOnly))
        );
    }

    #[test]
    fn inbound_trust_scope_refuses_malformed_claims() {
        let director = peer(TrustTier::Director, &["*"]);
        for bad in [
            serde_json::json!("admin"),
            serde_json::json!("ReadOnly"),
            serde_json::json!(" read-only "),
            serde_json::json!(""),
            serde_json::json!(42),
            serde_json::json!({"trusted": "full"}),
        ] {
            let err = resolve_inbound_trust_scope(&input(Some(bad.clone())), &director)
                .expect_err("malformed trust_scope must fail closed");
            assert!(
                err.contains("invalid 'trust_scope'"),
                "unexpected error for {bad}: {err}"
            );
        }
    }

    #[test]
    fn inbound_trust_scope_refuses_unauthorized_tier_or_project() {
        let worker = peer(TrustTier::Worker, &["*"]);
        let err = resolve_inbound_trust_scope(&input(Some(serde_json::json!("full"))), &worker)
            .expect_err("below-floor tier must never claim a scope");
        assert!(err.contains("minimum"));

        let scoped = peer(TrustTier::Director, &["proj-y"]);
        let err =
            resolve_inbound_trust_scope(&input(Some(serde_json::json!("unchecked"))), &scoped)
                .expect_err("unauthorized project must never claim a scope");
        assert!(err.contains("tenant boundary"));
    }

    #[test]
    fn trust_scope_wire_round_trip_is_exact() {
        for status in [
            TrustScopeStatus::Unchecked,
            TrustScopeStatus::Trusted(TrustScope::ReadOnly),
            TrustScopeStatus::Trusted(TrustScope::Full),
        ] {
            assert_eq!(
                TrustScopeStatus::from_wire_str(status.as_wire_str()),
                Some(status)
            );
        }
    }
}
