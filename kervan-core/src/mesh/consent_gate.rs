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

/// Identity fields one resolution candidate must expose. Empty `sas_code`
/// means the candidate has no SAS (discovered peers, CLI pair targets).
#[derive(Clone, Copy, Debug)]
pub struct IdentifierFields<'a> {
    pub node_id: &'a str,
    pub node_urn: &'a str,
    pub alias: &'a str,
    pub sas_code: &'a str,
}

/// Shared, ambiguity-refusing identifier resolution (#1197). Exact node id
/// and exact URN win outright; otherwise an exact SAS, a case-insensitive
/// alias, or a >=8-hex node-id prefix must resolve to exactly one candidate.
/// Several hits by the same fuzzy rule are an error, never a first-match.
/// Returns the winning candidate's node id, borrowed from the input.
pub fn resolve_identifier<'a>(
    identifier: &str,
    candidates: impl IntoIterator<Item = IdentifierFields<'a>>,
) -> Result<Option<&'a str>, String> {
    let q = identifier.trim();
    let stripped = q.strip_prefix("urn:kervan:node:").unwrap_or(q);
    let candidates: Vec<IdentifierFields<'a>> = candidates.into_iter().collect();

    for candidate in &candidates {
        if candidate.node_id == stripped || candidate.node_urn == q {
            return Ok(Some(candidate.node_id));
        }
    }

    for (label, hits) in [
        (
            "SAS code",
            candidates
                .iter()
                .filter(|c| !c.sas_code.is_empty() && c.sas_code == q)
                .map(|c| c.node_id)
                .collect::<Vec<_>>(),
        ),
        (
            "alias",
            candidates
                .iter()
                .filter(|c| c.alias.eq_ignore_ascii_case(q))
                .map(|c| c.node_id)
                .collect::<Vec<_>>(),
        ),
        (
            "node-id prefix",
            if stripped.len() >= 8 {
                candidates
                    .iter()
                    .filter(|c| c.node_id.starts_with(stripped))
                    .map(|c| c.node_id)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            },
        ),
    ] {
        match hits.len() {
            0 => continue,
            1 => return Ok(Some(hits[0])),
            _ => {
                let mut listed = hits;
                listed.sort_unstable();
                return Err(format!(
                    "'{identifier}' matches {} candidates by {label} ({}); use the full node id, URN, or SAS code to disambiguate",
                    listed.len(),
                    listed.join(", ")
                ));
            }
        }
    }
    Ok(None)
}

/// Core of `find_pending_node_id`: exact node id, exact URN, exact SAS code,
/// or a unique case-insensitive alias / >=8-hex prefix (#412).
pub(super) fn resolve_pending_identifier(
    pending: &PendingConsentMap,
    identifier: &str,
) -> Result<Option<String>, String> {
    let resolved = resolve_identifier(
        identifier,
        pending.iter().map(|(node_id, item)| IdentifierFields {
            node_id,
            node_urn: &item.candidate_peer.node_urn,
            alias: &item.candidate_peer.alias,
            sas_code: &item.sas_code,
        }),
    )?;
    Ok(resolved.map(str::to_string))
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
    if pending.len() > max {
        let excess = pending.len() - max;
        let mut order: Vec<(u64, &str, &str)> = pending
            .iter()
            .map(|(id, item)| {
                (
                    item.created_at,
                    item.candidate_peer.node_id.as_str(),
                    id.as_str(),
                )
            })
            .collect();
        order.sort_unstable();
        let to_evict: Vec<String> = order
            .into_iter()
            .take(excess)
            .map(|(_, _, id)| id.to_string())
            .collect();
        for node_id in to_evict {
            pending.remove(&node_id);
            evicted.push(node_id);
        }
    }
    if !evicted.is_empty() {
        tracing::debug!(
            evicted_count = evicted.len(),
            remaining = pending.len(),
            max,
            "consent gate evicted pending peers"
        );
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
#[path = "consent_gate_tests.rs"]
mod tests;
