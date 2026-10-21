//! Fleet-level artifact fold (#208 W5): sha-dedupe across viewpoints.
//!
//! Extends the Phase-1 `by_content_hash` handling to the fleet layer. A
//! node-local catalog fold indexes one store's entries by content hash;
//! this fold consumes `CatalogEventEnvelope`s from the FleetEventBus —
//! where both sides of a CAS transfer meet (the publisher's origin event
//! and the landing node's event, propagated by the bus/mesh bridge) — and
//! collapses them into ONE logical artifact per `content_sha256` carrying
//! every viewpoint observed. Sensitive stamps (`min_viewer_tier`) ride the
//! registration events and gate visibility through the shared
//! [`crate::engine::catalog::federation::tier_gate`].
//!
//! The fold is wired into the daemon's fleet bus listener
//! ([`super::FederatedCatalog::spawn_bus_listener`]) and is bounded: at
//! [`MAX_TRACKED_ARTIFACTS`] logical artifacts the stalest (least
//! recently refreshed) one is evicted, so long-running daemons cannot
//! accumulate unbounded fleet state.

use std::collections::HashMap;

use crate::engine::catalog::event_bus::CatalogEventEnvelope;
use crate::engine::catalog::federation::tier_gate;
use crate::engine::catalog::store::CatalogEvent;
use crate::mesh::peers::TrustTier;

use std::str::FromStr as _;

/// Upper bound on tracked logical artifacts. Eviction keeps memory flat on
/// long-running daemons; the value comfortably exceeds a fleet's live
/// artifact churn between refreshes.
pub const MAX_TRACKED_ARTIFACTS: usize = 4096;

/// One node's registration of a content-addressed artifact: who registered
/// (origin stamp + perspective) and where the event came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactViewpoint {
    pub urn: Option<String>,
    /// Mesh node the bytes originated from (publisher or peer URN).
    pub origin_node: Option<String>,
    /// `"publisher"` on the producing node, `"landing"` on the receiving
    /// node; `None` for legacy/non-CAS producers.
    pub perspective: Option<String>,
    /// Whether the registering path vouched for attestation state.
    pub attested: Option<bool>,
    /// Project the event was published under.
    pub source_project: String,
    /// Envelope timestamp (unix seconds) of the registration event.
    pub timestamp: u64,
}

/// One logical artifact: a content sha plus every observed viewpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicalArtifact {
    pub content_sha256: String,
    pub viewpoints: Vec<ArtifactViewpoint>,
    /// Strictest `min_viewer_tier` stamp across viewpoints (a TrustTier
    /// name); `None` = visible-with-origin to every paired peer.
    pub min_viewer_tier: Option<String>,
}

impl LogicalArtifact {
    /// Newest envelope timestamp across viewpoints (eviction key).
    fn last_refresh(&self) -> u64 {
        self.viewpoints
            .iter()
            .map(|v| v.timestamp)
            .max()
            .unwrap_or(0)
    }

    /// W6 gate: visible when the viewer's tier outranks the strictest
    /// stamp. Malformed stamps hide the artifact (fail closed, delegated
    /// to [`tier_gate`]).
    pub fn visible_to(&self, viewer: TrustTier) -> bool {
        let meta = serde_json::json!({
            tier_gate::MIN_VIEWER_TIER_KEY: self.min_viewer_tier,
        });
        tier_gate::visible_to(&meta, viewer)
    }
}

/// Strictest-stamp merge. Malformed stamps are treated as the strictest
/// possible gate (an unreadable tier can never widen visibility), so a
/// malformed value on either side wins; two parseable stamps keep the one
/// with the higher tier rank.
fn merge_stamp(current: Option<&str>, incoming: &str) -> String {
    let Ok(incoming_tier) = TrustTier::from_str(incoming) else {
        return incoming.to_string();
    };
    match current.map(|c| TrustTier::from_str(c).ok()) {
        None => incoming.to_string(),
        // Malformed current hides; a parseable incoming never loosens it.
        Some(None) => current.unwrap_or(incoming).to_string(),
        Some(Some(current_tier)) => {
            if incoming_tier.rank() > current_tier.rank() {
                incoming.to_string()
            } else {
                current.unwrap_or(incoming).to_string()
            }
        }
    }
}

/// In-memory fold over fleet registration events, keyed by content sha.
#[derive(Default)]
pub struct FleetArtifactFold {
    by_content_hash: HashMap<String, LogicalArtifact>,
}

impl FleetArtifactFold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one fleet envelope. Only sha-anchored `EntryRegistered`
    /// events participate; every other envelope is a no-op (legacy events
    /// without a sha and future event kinds alike).
    pub fn apply(&mut self, envelope: &CatalogEventEnvelope) {
        if let CatalogEvent::EntryRegistered {
            ref content_sha256,
            ref origin_node,
            ref perspective,
            ref attested,
            ref min_viewer_tier,
            ..
        } = envelope.event
        {
            let Some(sha) = content_sha256 else {
                return;
            };
            if self.by_content_hash.len() >= MAX_TRACKED_ARTIFACTS
                && !self.by_content_hash.contains_key(sha)
            {
                self.evict_stalest();
            }
            let viewpoint = ArtifactViewpoint {
                urn: envelope.urn.clone(),
                origin_node: origin_node.clone().or_else(|| envelope.origin_node.clone()),
                perspective: perspective.clone(),
                attested: *attested,
                source_project: envelope.source_project.clone(),
                timestamp: envelope.timestamp,
            };
            let artifact =
                self.by_content_hash
                    .entry(sha.clone())
                    .or_insert_with(|| LogicalArtifact {
                        content_sha256: sha.clone(),
                        viewpoints: Vec::new(),
                        min_viewer_tier: min_viewer_tier.clone(),
                    });
            // Same node re-registering the same viewpoint (idempotent
            // re-publish/re-land) refreshes in place instead of piling up.
            artifact.viewpoints.retain(|v| {
                !(v.origin_node == viewpoint.origin_node && v.perspective == viewpoint.perspective)
            });
            artifact.viewpoints.push(viewpoint);
            // Keep the strictest stamp across viewpoints (fail closed on
            // malformed values — see `merge_stamp`).
            if let Some(stamp) = min_viewer_tier {
                artifact.min_viewer_tier =
                    Some(merge_stamp(artifact.min_viewer_tier.as_deref(), stamp));
            }
        }
    }

    /// Evicts the logical artifact least recently refreshed. Eviction is
    /// O(n) but only runs at the tracking cap, which long-lived daemons
    /// hit rarely relative to event rate.
    fn evict_stalest(&mut self) {
        if let Some(stalest) = self
            .by_content_hash
            .values()
            .min_by_key(|a| a.last_refresh())
            .map(|a| a.content_sha256.clone())
        {
            self.by_content_hash.remove(&stalest);
        }
    }

    /// The logical artifact for a sha, if the fold observed one.
    pub fn find_by_sha(&self, content_sha256: &str) -> Option<&LogicalArtifact> {
        self.by_content_hash.get(content_sha256)
    }

    /// Every tracked logical artifact (snapshot consumers iterate this).
    pub fn artifacts(&self) -> impl Iterator<Item = &LogicalArtifact> {
        self.by_content_hash.values()
    }

    /// Every logical artifact visible to `viewer` (W6 gate).
    pub fn visible_to(&self, viewer: TrustTier) -> Vec<&LogicalArtifact> {
        self.by_content_hash
            .values()
            .filter(|a| a.visible_to(viewer))
            .collect()
    }

    /// Total distinct logical artifacts observed.
    pub fn len(&self) -> usize {
        self.by_content_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_content_hash.is_empty()
    }
}
