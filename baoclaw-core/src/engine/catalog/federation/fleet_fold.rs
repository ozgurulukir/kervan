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

use std::collections::HashMap;

use crate::engine::catalog::event_bus::CatalogEventEnvelope;
use crate::engine::catalog::federation::tier_gate;
use crate::engine::catalog::store::CatalogEvent;
use crate::mesh::peers::TrustTier;

use std::str::FromStr as _;

/// One node's registration of a content-addressed artifact: who registered
/// (origin stamp + perspective) and where the event came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactViewpoint {
    pub urn: String,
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
            let viewpoint = ArtifactViewpoint {
                urn: envelope.urn.clone().unwrap_or_default(),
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
            // Keep the strictest stamp across viewpoints.
            if let Some(stamp) = min_viewer_tier {
                let current = artifact.min_viewer_tier.clone();
                let stricter = match (
                    current.as_deref().and_then(|s| TrustTier::from_str(s).ok()),
                    TrustTier::from_str(stamp).ok(),
                ) {
                    (Some(a), Some(b)) => Some(if b.rank() > a.rank() {
                        stamp.clone()
                    } else {
                        current.clone().unwrap_or_else(|| stamp.clone())
                    }),
                    (None, Some(_)) => Some(stamp.clone()),
                    _ => current,
                };
                artifact.min_viewer_tier = stricter;
            }
        }
    }

    /// The logical artifact for a sha, if the fold observed one.
    pub fn find_by_sha(&self, content_sha256: &str) -> Option<&LogicalArtifact> {
        self.by_content_hash.get(content_sha256)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::IndexCategory;
    use crate::engine::catalog::store::{PERSPECTIVE_LANDING, PERSPECTIVE_PUBLISHER};

    fn envelope(
        seq: u64,
        sha: &str,
        origin: Option<&str>,
        perspective: Option<&str>,
        min_viewer_tier: Option<&str>,
    ) -> CatalogEventEnvelope {
        let urn = format!("urn:baoclaw:artifact:proj-x:{sha}");
        CatalogEventEnvelope {
            seq,
            timestamp: 1000 + seq,
            source_project: "proj-x".to_string(),
            urn: Some(urn.clone()),
            event: CatalogEvent::EntryRegistered {
                urn,
                category: IndexCategory::Artifact,
                path: format!("out/{sha}.md"),
                size_bytes: 1,
                content_sha256: Some(sha.to_string()),
                origin_node: origin.map(str::to_string),
                agent_id: None,
                team_id: None,
                perspective: perspective.map(str::to_string),
                attested: Some(true),
                min_viewer_tier: min_viewer_tier.map(str::to_string),
            },
            origin_node: origin.map(str::to_string),
            hop_count: 0,
            correlation_id: None,
        }
    }

    /// W5 core: publisher + landing events for the same sha fold into ONE
    /// logical artifact carrying both viewpoints, tagged with origin and
    /// attestation state.
    #[test]
    fn t_two_viewpoints_one_logical_artifact() {
        let mut fold = FleetArtifactFold::new();
        fold.apply(&envelope(
            1,
            "abc",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
        fold.apply(&envelope(
            2,
            "abc",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_LANDING),
            None,
        ));

        assert_eq!(fold.len(), 1, "same sha = one logical artifact");
        let art = fold.find_by_sha("abc").expect("sha must resolve");
        assert_eq!(art.viewpoints.len(), 2);
        assert!(art
            .viewpoints
            .iter()
            .any(|v| v.perspective.as_deref() == Some(PERSPECTIVE_PUBLISHER)));
        assert!(art
            .viewpoints
            .iter()
            .any(|v| v.perspective.as_deref() == Some(PERSPECTIVE_LANDING)));
        assert!(art.viewpoints.iter().all(|v| v.attested == Some(true)));
        assert!(art
            .viewpoints
            .iter()
            .all(|v| v.origin_node.as_deref() == Some("urn:baoclaw:node:a")));
    }

    /// Distinct shas stay distinct logical artifacts; legacy events
    /// without a sha never enter the fold.
    #[test]
    fn t_distinct_shas_and_legacy_events() {
        let mut fold = FleetArtifactFold::new();
        fold.apply(&envelope(
            1,
            "aaa",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
        fold.apply(&envelope(
            2,
            "bbb",
            Some("urn:baoclaw:node:b"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
        let mut legacy = envelope(3, "ccc", None, None, None);
        if let CatalogEvent::EntryRegistered {
            ref mut content_sha256,
            ..
        } = legacy.event
        {
            *content_sha256 = None;
        }
        fold.apply(&legacy);

        assert_eq!(fold.len(), 2, "two anchored shas, legacy ignored");
        assert!(fold.find_by_sha("ccc").is_none());
    }

    /// Idempotent re-registration by the same node+perspective refreshes
    /// instead of duplicating.
    #[test]
    fn t_same_node_republish_refreshes() {
        let mut fold = FleetArtifactFold::new();
        fold.apply(&envelope(
            1,
            "abc",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
        fold.apply(&envelope(
            2,
            "abc",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
        assert_eq!(fold.find_by_sha("abc").unwrap().viewpoints.len(), 1);
    }

    /// W6: a director-stamped artifact is absent for a worker viewer and
    /// present for a director; unstamped artifacts are visible to both.
    #[test]
    fn t_sensitive_stamp_gates_visibility() {
        let mut fold = FleetArtifactFold::new();
        fold.apply(&envelope(
            1,
            "open",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            None,
        ));
        fold.apply(&envelope(
            2,
            "secret",
            Some("urn:baoclaw:node:a"),
            Some(PERSPECTIVE_PUBLISHER),
            Some("director"),
        ));

        let worker_view: Vec<&str> = {
            let mut v: Vec<&str> = fold
                .visible_to(TrustTier::Worker)
                .iter()
                .map(|a| a.content_sha256.as_str())
                .collect();
            v.sort_unstable();
            v
        };
        assert_eq!(
            worker_view,
            vec!["open"],
            "worker sees only the open artifact"
        );

        // The fold's `visible_to` follows HashMap iteration order; compare
        // as a sorted set.
        let mut director_view: Vec<&str> = fold
            .visible_to(TrustTier::Director)
            .iter()
            .map(|a| a.content_sha256.as_str())
            .collect();
        director_view.sort_unstable();
        assert_eq!(director_view, vec!["open", "secret"], "director sees both");
    }
}
