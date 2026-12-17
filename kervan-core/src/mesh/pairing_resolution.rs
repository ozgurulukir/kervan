//! #1197 — CLI-facing discovered-peer resolution.
//!
//! `cmd_pair` (bin crate) uses the same ambiguity-refusing resolver as the
//! Consent Gate and `PairingState`, instead of a first-match `iter().find`.

use super::{resolve_identifier, DiscoveredPeer, IdentifierFields};

/// A URN is an identifier even though it contains `:`; only real host:port
/// literals bypass the discovery scan in `kervan mesh pair`.
pub fn is_endpoint_literal(target: &str) -> bool {
    target.contains(':') && !target.starts_with("urn:kervan:node:")
}

/// Resolves a pair target against scanned peers. `Ok(None)` means the caller
/// should pass the target through as a literal endpoint.
pub fn resolve_pair_endpoint(
    items: &[DiscoveredPeer],
    target: &str,
) -> Result<Option<String>, String> {
    let node_id = match resolve_identifier(
        target,
        items.iter().map(|p| IdentifierFields {
            node_id: &p.node_id,
            node_urn: &p.node_urn,
            alias: &p.alias,
            sas_code: "",
        }),
    )? {
        Some(id) => id,
        None => return Ok(None),
    };
    let peer = items
        .iter()
        .find(|p| p.node_id == node_id)
        .ok_or_else(|| format!("resolved node id '{node_id}' is missing from the scan"))?;
    Ok(peer.endpoints.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::ReachabilityStatus;

    fn peer(id: &str, alias: &str) -> DiscoveredPeer {
        DiscoveredPeer {
            node_id: id.to_string(),
            node_urn: format!("urn:kervan:node:{id}"),
            alias: alias.to_string(),
            endpoints: vec![format!("10.0.0.1:4242/{id}")],
            capabilities: vec![],
            last_seen_at: 1,
            is_pinned: false,
            is_blocked: false,
            reachability: ReachabilityStatus::Unchecked,
            last_verified_at: None,
            reachable_endpoint: None,
        }
    }

    #[test]
    fn pair_endpoint_resolution_refuses_ambiguity_and_accepts_urns() {
        assert!(is_endpoint_literal("10.0.0.1:4242"));
        assert!(!is_endpoint_literal("worker-box"));
        assert!(!is_endpoint_literal("urn:kervan:node:aaaaaaaa1111"));

        let items = [
            peer("aaaaaaaa1111", "worker"),
            peer("aaaaaaaa2222", "other"),
        ];
        assert_eq!(
            resolve_pair_endpoint(&items, "worker").unwrap().as_deref(),
            Some("10.0.0.1:4242/aaaaaaaa1111")
        );
        assert_eq!(
            resolve_pair_endpoint(&items, "urn:kervan:node:aaaaaaaa2222")
                .unwrap()
                .as_deref(),
            Some("10.0.0.1:4242/aaaaaaaa2222")
        );
        assert_eq!(
            resolve_pair_endpoint(&items, "aaaaaaaa1")
                .unwrap()
                .as_deref(),
            Some("10.0.0.1:4242/aaaaaaaa1111")
        );
        assert!(resolve_pair_endpoint(&items, "deadbeef").unwrap().is_none());

        let ambiguous = [
            peer("aaaaaaaa1111", "worker"),
            peer("bbbbbbbb2222", "WORKER"),
        ];
        assert!(resolve_pair_endpoint(&ambiguous, "worker")
            .unwrap_err()
            .contains("2 candidates by alias"));
    }
}
