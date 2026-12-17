//! #1197: discovered-peer resolution must share the consent-gate
//! ambiguity rule instead of returning the first matching cache entry.

use super::{DiscoveredPeer, PairingState, ReachabilityStatus};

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

#[tokio::test]
async fn find_discovered_refuses_ambiguous_alias_and_prefix() {
    let state = PairingState::new();
    state.record_peer(peer("aaaaaaaa1111", "worker")).await;
    state.record_peer(peer("aaaaaaaa2222", "WORKER")).await;

    let err = state.find_discovered("worker").await.unwrap_err();
    assert!(err.contains("2 candidates by alias"), "{err}");
    let err = state.find_discovered("aaaaaaaa").await.unwrap_err();
    assert!(err.contains("node-id prefix"), "{err}");

    // Exact identifiers and the URN still win over fuzzy collisions.
    let exact = state
        .find_discovered("aaaaaaaa1111")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exact.alias, "worker");
    let urn = state
        .find_discovered("urn:kervan:node:aaaaaaaa2222")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(urn.node_id, "aaaaaaaa2222");
    assert!(state
        .find_discovered("cccccccc3333")
        .await
        .unwrap()
        .is_none());
}
