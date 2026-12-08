// Consent Gate helpers & connection-permit admission (extracted from transport.rs).

use super::peers::MeshPeer;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;

/// Candidate peer awaiting operator Consent Gate approval.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingConsentItem {
    pub candidate_peer: MeshPeer,
    pub sas_code: String,
    pub remote_addr: String,
    pub created_at: u64,
}

/// Pending consent entries carry no Noise session: the responder drops the
/// framed stream once the handshake ends, so an approved candidate always
/// re-establishes its channel through the normal pinned reconnect path
/// (issue #446) — no session is ever inserted without a stream attached.
pub type PendingConsentMap = HashMap<String, PendingConsentItem>;

fn matching_pending_ids(
    pending: &PendingConsentMap,
    pred: impl Fn(&str, &PendingConsentItem) -> bool,
) -> Vec<String> {
    pending
        .iter()
        .filter(|(id, item)| pred(id.as_str(), item))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Core of `find_pending_node_id`: exact node id, exact URN, exact SAS code,
/// or a unique case-insensitive alias / >=8-hex prefix (#412).
pub(super) fn resolve_pending_identifier(
    pending: &PendingConsentMap,
    identifier: &str,
) -> Result<Option<String>, String> {
    let q = identifier.trim();
    let stripped = q.strip_prefix("urn:kervan:node:").unwrap_or(q);

    for (node_id, item) in pending.iter() {
        if node_id == stripped || item.candidate_peer.node_urn == q {
            return Ok(Some(node_id.clone()));
        }
    }

    let sas_hits = matching_pending_ids(pending, |_, item| item.sas_code == q);
    let alias_hits = matching_pending_ids(pending, |_, item| {
        item.candidate_peer.alias.eq_ignore_ascii_case(q)
    });
    let prefix_hits = if stripped.len() >= 8 {
        matching_pending_ids(pending, |id, _| id.starts_with(stripped))
    } else {
        Vec::new()
    };

    for (label, hits) in [
        ("SAS code", sas_hits),
        ("alias", alias_hits),
        ("node-id prefix", prefix_hits),
    ] {
        match hits.len() {
            0 => continue,
            1 => return Ok(Some(hits.into_iter().next().expect("len checked"))),
            _ => {
                let mut listed = hits.clone();
                listed.sort();
                return Err(format!(
                    "'{identifier}' matches {} pending consent candidates by {label} ({}); use the full node id, URN, or SAS code to disambiguate",
                    listed.len(),
                    listed.join(", ")
                ));
            }
        }
    }
    Ok(None)
}

/// Insert-time maintenance: prunes entries older than `ttl_secs` and evicts
/// oldest candidates above `max` (deterministic node-id tie-break, #413).
pub(super) fn admit_pending_consent(
    pending: &mut PendingConsentMap,
    ttl_secs: u64,
    max: usize,
    now: u64,
) -> Vec<String> {
    let mut evicted = Vec::new();
    let expired: Vec<String> = pending
        .iter()
        .filter(|(_, item)| now.saturating_sub(item.created_at) >= ttl_secs)
        .map(|(node_id, _)| node_id.clone())
        .collect();
    for node_id in expired {
        pending.remove(&node_id);
        evicted.push(node_id);
    }
    while pending.len() > max {
        let oldest = pending
            .iter()
            .min_by_key(|(_, item)| (item.created_at, item.candidate_peer.node_id.clone()))
            .map(|(node_id, _)| node_id.clone());
        match oldest {
            Some(node_id) => {
                pending.remove(&node_id);
                evicted.push(node_id);
            }
            None => break,
        }
    }
    evicted
}

/// Acquires one of the bounded connection-handler permits (#446).
pub(super) fn try_acquire_connection_permit(
    permits: &Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit, io::Error> {
    permits.clone().try_acquire_owned().map_err(|_| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "mesh concurrent connection handler limit reached",
        )
    })
}

#[cfg(test)]
mod tests {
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
        assert!(err.contains("2 pending consent candidates"), "{err}");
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
}
