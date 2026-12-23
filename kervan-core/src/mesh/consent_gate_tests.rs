//! #1197: shared identifier resolution and consent-gate admission tests.

use super::super::peers::TrustTier;
use super::*;

fn pending_item(node_id: &str, created_at: u64) -> (String, PendingConsentItem) {
    let candidate = MeshPeer {
        node_id: node_id.to_string(),
        node_urn: format!("urn:kervan:node:{node_id}"),
        alias: format!("alias-{node_id}"),
        public_key_base64: "test-key".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: created_at,
        last_seen_at: created_at,
        pinned_at: 0,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    (
        node_id.to_string(),
        PendingConsentItem {
            candidate_peer: candidate,
            sas_code: format!("00{node_id}-000"),
            remote_addr: "127.0.0.1:9".to_string(),
            created_at,
        },
    )
}

#[test]
fn pending_identifier_resolution_refuses_ambiguity() {
    let mut map: PendingConsentMap = PendingConsentMap::new();
    let (ka, va) = pending_item("aaaaaaaa1111", 1);
    let (kb, vb) = pending_item("aaaaaaaa2222", 2);
    map.insert(ka, va);
    map.insert(kb, vb);
    map.get_mut("aaaaaaaa1111").unwrap().sas_code = "111-111".to_string();
    map.get_mut("aaaaaaaa2222").unwrap().sas_code = "222-222".to_string();

    assert_eq!(
        resolve_pending_identifier(&map, "aaaaaaaa1111")
            .unwrap()
            .as_deref(),
        Some("aaaaaaaa1111")
    );
    assert_eq!(
        resolve_pending_identifier(&map, "urn:kervan:node:aaaaaaaa2222")
            .unwrap()
            .as_deref(),
        Some("aaaaaaaa2222")
    );
    assert_eq!(
        resolve_pending_identifier(&map, "222-222")
            .unwrap()
            .as_deref(),
        Some("aaaaaaaa2222")
    );

    map.get_mut("aaaaaaaa1111").unwrap().candidate_peer.alias = "shared".to_string();
    map.get_mut("aaaaaaaa2222").unwrap().candidate_peer.alias = "shared".to_string();
    let err = resolve_pending_identifier(&map, "shared").unwrap_err();
    assert!(err.contains("2 candidates"), "{err}");
    assert!(
        err.contains("aaaaaaaa1111") && err.contains("aaaaaaaa2222"),
        "{err}"
    );

    let err = resolve_pending_identifier(&map, "aaaaaaaa").unwrap_err();
    assert!(err.contains("node-id prefix"), "{err}");

    map.get_mut("aaaaaaaa2222").unwrap().candidate_peer.alias = "unique-b".to_string();
    assert_eq!(
        resolve_pending_identifier(&map, "UNIQUE-B")
            .unwrap()
            .as_deref(),
        Some("aaaaaaaa2222")
    );
    assert_eq!(
        resolve_pending_identifier(&map, "aaaaaaaa1")
            .unwrap()
            .as_deref(),
        Some("aaaaaaaa1111")
    );
    assert!(resolve_pending_identifier(&map, "ffffffff")
        .unwrap()
        .is_none());
    assert!(resolve_pending_identifier(&map, "aaaaaa")
        .unwrap()
        .is_none());
}

/// #1197: the shared resolver also serves non-consent candidate sets
/// (discovered peers / CLI pair targets) and refuses ambiguous matches.
#[test]
fn generic_identifier_resolution_refuses_ambiguous_alias_and_prefix() {
    let a = IdentifierFields {
        node_id: "aaaaaaaa1111",
        node_urn: "urn:kervan:node:aaaaaaaa1111",
        alias: "shared",
        sas_code: "",
    };
    let b = IdentifierFields {
        node_id: "aaaaaaaa2222",
        node_urn: "urn:kervan:node:aaaaaaaa2222",
        alias: "SHARED",
        sas_code: "",
    };
    let candidates = [a, b];

    assert_eq!(
        resolve_identifier(" urn:kervan:node:aaaaaaaa2222 ", candidates).unwrap(),
        Some("aaaaaaaa2222")
    );
    assert_eq!(
        resolve_identifier("aaaaaaaa1111", candidates).unwrap(),
        Some("aaaaaaaa1111")
    );
    assert!(resolve_identifier("shared", candidates)
        .unwrap_err()
        .contains("2 candidates by alias"));
    assert!(resolve_identifier("aaaaaaaa", candidates)
        .unwrap_err()
        .contains("node-id prefix"));
    assert!(resolve_identifier("short", candidates).unwrap().is_none());
    // No SAS field on these candidates: an empty query must not match them.
    assert!(resolve_identifier("", candidates).unwrap().is_none());

    let unique = [IdentifierFields {
        node_id: "bbbbbbbb1111",
        node_urn: "urn:kervan:node:bbbbbbbb1111",
        alias: "worker",
        sas_code: "",
    }];
    assert_eq!(
        resolve_identifier("WORKER", unique).unwrap(),
        Some("bbbbbbbb1111")
    );
    assert_eq!(
        resolve_identifier("bbbbbbbb", unique).unwrap(),
        Some("bbbbbbbb1111")
    );
}

#[test]
fn pending_consent_prune_drops_expired_entries() {
    let now = 1_000_000u64;
    let mut map: PendingConsentMap = PendingConsentMap::new();
    let (k1, v1) = pending_item("node-old", now - 601);
    let (k2, v2) = pending_item("node-fresh", now - 1);
    map.insert(k1, v1);
    map.insert(k2, v2);

    let evicted = admit_pending_consent(&mut map, 600, 32, now);
    assert_eq!(evicted, vec!["node-old".to_string()]);
    assert!(!map.contains_key("node-old"));
    assert!(map.contains_key("node-fresh"));
}

#[test]
fn pending_consent_cap_evicts_oldest_first() {
    let now = 1_000_000u64;
    let mut map: PendingConsentMap = PendingConsentMap::new();
    for (i, age) in [50u64, 40, 30].iter().enumerate() {
        let (k, v) = pending_item(&format!("node-{i}"), now - age);
        map.insert(k, v);
    }
    let evicted = admit_pending_consent(&mut map, 600, 2, now);
    assert_eq!(evicted, vec!["node-0".to_string()]);
    assert!(!map.contains_key("node-0"));
    assert!(map.contains_key("node-1"));
    assert!(map.contains_key("node-2"));
}

#[test]
fn pending_consent_cap_evicts_multiple_with_deterministic_tie_break() {
    let now = 1_000_000u64;
    let mut map: PendingConsentMap = PendingConsentMap::new();
    for id in ["node-c", "node-a", "node-b", "node-d"] {
        let (k, v) = pending_item(id, now - 10);
        map.insert(k, v);
    }
    let evicted = admit_pending_consent(&mut map, 600, 2, now);
    assert_eq!(evicted, vec!["node-a".to_string(), "node-b".to_string()]);
    assert_eq!(map.len(), 2);
    assert!(map.contains_key("node-c"));
    assert!(map.contains_key("node-d"));
}

#[test]
fn pending_consent_cap_floor_is_one() {
    let now = 1_000_000u64;
    let mut map: PendingConsentMap = PendingConsentMap::new();
    let (k, v) = pending_item("node-a", now);
    map.insert(k, v);
    let evicted = admit_pending_consent(&mut map, 600, 0, now);
    assert_eq!(evicted, vec!["node-a".to_string()]);
    assert!(map.is_empty());
}

#[test]
fn connection_permit_cap_rejects_beyond_limit() {
    let permits = Arc::new(tokio::sync::Semaphore::new(1));
    let first = try_acquire_connection_permit(&permits).expect("first permit");
    assert_eq!(permits.available_permits(), 0);
    let err = try_acquire_connection_permit(&permits).expect_err("cap exceeded");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert!(err.to_string().contains("limit reached"));
    drop(first);
    assert!(try_acquire_connection_permit(&permits).is_ok());
}
