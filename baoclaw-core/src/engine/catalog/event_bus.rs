use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::entry::{IndexCategory, IndexEntry};
use super::store::CatalogEvent;

/// Broadcast envelope containing a catalog mutation and fleet routing metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogEventEnvelope {
    pub seq: u64,
    pub timestamp: u64,
    pub source_project: String,
    pub urn: Option<String>,
    pub event: CatalogEvent,
    // Distributed Mesh Extensions (Plan 23C)
    #[serde(default)]
    pub origin_node: Option<String>,
    #[serde(default)]
    pub hop_count: u8,
    #[serde(default)]
    pub correlation_id: Option<String>,
}

/// Filter criteria for selective event subscription across workspaces.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetEventFilter {
    pub project: Option<String>,
    pub urn_prefix: Option<String>,
    pub category: Option<IndexCategory>,
}

impl FleetEventFilter {
    pub fn matches(&self, envelope: &CatalogEventEnvelope) -> bool {
        if let Some(ref proj) = self.project {
            if !envelope.source_project.eq_ignore_ascii_case(proj) {
                return false;
            }
        }
        if let Some(ref pfx) = self.urn_prefix {
            match &envelope.urn {
                Some(urn) if urn.starts_with(pfx) => {}
                _ => return false,
            }
        }
        if let Some(cat) = self.category {
            match &envelope.event {
                CatalogEvent::EntryRegistered { category, .. }
                | CatalogEvent::EntryUpdated { category, .. } => {
                    if *category != cat {
                        return false;
                    }
                }
                CatalogEvent::EntryRemoved { urn } | CatalogEvent::EntryInvalidated { urn, .. } => {
                    let parsed_cat =
                        IndexEntry::parse_urn(urn)
                            .ok()
                            .map(|(c, _, _)| c)
                            .or_else(|| {
                                envelope
                                    .urn
                                    .as_deref()
                                    .and_then(|u| IndexEntry::parse_urn(u).ok())
                                    .map(|(c, _, _)| c)
                            });
                    match parsed_cat {
                        Some(entry_cat) if entry_cat == cat => {}
                        _ => return false,
                    }
                }
            }
        }
        true
    }
}

/// In-memory publish-subscribe event hub interconnecting sessions within the daemon.
pub struct FleetEventBus {
    tx: broadcast::Sender<CatalogEventEnvelope>,
    seq_counter: AtomicU64,
    local_node_urn: std::sync::RwLock<Option<String>>,
}

impl FleetEventBus {
    /// Create a new FleetEventBus with the given broadcast buffer capacity.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(16));
        Self {
            tx,
            seq_counter: AtomicU64::new(1),
            local_node_urn: std::sync::RwLock::new(None),
        }
    }

    /// Sets the local sovereign node URN for origin tagging on broadcast events.
    pub fn set_node_urn(&self, urn: impl Into<String>) {
        if let Ok(mut guard) = self.local_node_urn.write() {
            *guard = Some(urn.into());
        }
    }

    /// Returns the local sovereign node URN, if configured.
    pub fn get_node_urn(&self) -> Option<String> {
        self.local_node_urn.read().ok().and_then(|g| g.clone())
    }

    /// Publish a catalog event from a source workspace into the fleet bus.
    pub fn publish(&self, source_project: impl Into<String>, event: CatalogEvent) -> usize {
        let urn = match &event {
            CatalogEvent::EntryRegistered { urn, .. }
            | CatalogEvent::EntryUpdated { urn, .. }
            | CatalogEvent::EntryRemoved { urn }
            | CatalogEvent::EntryInvalidated { urn, .. } => Some(urn.clone()),
        };
        let seq = self.seq_counter.fetch_add(1, Ordering::SeqCst);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let envelope = CatalogEventEnvelope {
            seq,
            timestamp,
            source_project: source_project.into(),
            urn,
            event,
            origin_node: self.get_node_urn(),
            hop_count: 0,
            correlation_id: None,
        };

        self.tx.send(envelope).unwrap_or(0)
    }

    /// Publish a foreign catalog event received from the mesh bridge into the local fleet bus.
    /// Preserves original sequence, timestamp, origin node, and hop count without incrementing local sequence.
    pub fn publish_foreign(&self, envelope: CatalogEventEnvelope) -> usize {
        self.tx.send(envelope).unwrap_or(0)
    }

    /// Subscribe to raw event stream.
    pub fn subscribe(&self) -> broadcast::Receiver<CatalogEventEnvelope> {
        self.tx.subscribe()
    }

    /// Current active subscriber count.
    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_fleet_event_bus_pub_sub() {
        let bus = FleetEventBus::new(64);
        let mut rx = bus.subscribe();

        let event = CatalogEvent::EntryInvalidated {
            urn: "urn:baoclaw:artifact:shared-sdk:types.d.ts".to_string(),
            reason: "API break".to_string(),
        };

        let delivered = bus.publish("shared-sdk", event);
        assert_eq!(delivered, 1);

        let envelope = rx.recv().await.expect("Failed to receive envelope");
        assert_eq!(envelope.seq, 1);
        assert_eq!(envelope.source_project, "shared-sdk");
        assert_eq!(
            envelope.urn.as_deref(),
            Some("urn:baoclaw:artifact:shared-sdk:types.d.ts")
        );
        match envelope.event {
            CatalogEvent::EntryInvalidated { urn, reason } => {
                assert_eq!(urn, "urn:baoclaw:artifact:shared-sdk:types.d.ts");
                assert_eq!(reason, "API break");
            }
            _ => panic!("Unexpected event kind"),
        }
    }

    #[test]
    fn test_fleet_event_filter() {
        let envelope = CatalogEventEnvelope {
            seq: 42,
            timestamp: 100,
            source_project: "shared-sdk".to_string(),
            urn: Some("urn:baoclaw:artifact:shared-sdk:api.json".to_string()),
            event: CatalogEvent::EntryRegistered {
                urn: "urn:baoclaw:artifact:shared-sdk:api.json".to_string(),
                category: IndexCategory::Artifact,
                path: "api.json".to_string(),
                size_bytes: 1024,
                content_sha256: None,
                origin_node: None,
                agent_id: None,
                team_id: None,
                perspective: None,
                attested: None,
                min_viewer_tier: None,
            },
            origin_node: None,
            hop_count: 0,
            correlation_id: None,
        };

        let f_matching = FleetEventFilter {
            project: Some("shared-sdk".to_string()),
            urn_prefix: Some("urn:baoclaw:artifact:shared-sdk".to_string()),
            category: Some(IndexCategory::Artifact),
        };
        assert!(f_matching.matches(&envelope));

        let f_wrong_proj = FleetEventFilter {
            project: Some("other-repo".to_string()),
            ..Default::default()
        };
        assert!(!f_wrong_proj.matches(&envelope));

        let f_wrong_cat = FleetEventFilter {
            category: Some(IndexCategory::Skill),
            ..Default::default()
        };
        assert!(!f_wrong_cat.matches(&envelope));

        let inv_envelope = CatalogEventEnvelope {
            seq: 43,
            timestamp: 101,
            source_project: "shared-sdk".to_string(),
            urn: Some("urn:baoclaw:artifact:shared-sdk:api.json".to_string()),
            event: CatalogEvent::EntryInvalidated {
                urn: "urn:baoclaw:artifact:shared-sdk:api.json".to_string(),
                reason: "deprecated".to_string(),
            },
            origin_node: None,
            hop_count: 0,
            correlation_id: None,
        };
        assert!(f_matching.matches(&inv_envelope));
        assert!(!f_wrong_cat.matches(&inv_envelope));
    }

    #[tokio::test]
    async fn test_fleet_event_bus_mesh_origin_and_publish_foreign() {
        let bus = FleetEventBus::new(32);
        bus.set_node_urn("urn:baoclaw:node:local-coordinator");
        assert_eq!(
            bus.get_node_urn().as_deref(),
            Some("urn:baoclaw:node:local-coordinator")
        );

        let mut rx = bus.subscribe();

        // 1. Local publish populates origin_node and hop_count = 0
        bus.publish(
            "my-repo",
            CatalogEvent::EntryInvalidated {
                urn: "urn:baoclaw:artifact:my-repo:schema.json".to_string(),
                reason: "Modified".to_string(),
            },
        );

        let env1 = rx.recv().await.unwrap();
        assert_eq!(
            env1.origin_node.as_deref(),
            Some("urn:baoclaw:node:local-coordinator")
        );
        assert_eq!(env1.hop_count, 0);

        // 2. Foreign publish preserves foreign metadata and sequence
        let foreign_envelope = CatalogEventEnvelope {
            seq: 999,
            timestamp: 1234567,
            source_project: "remote-worker".to_string(),
            urn: Some("urn:baoclaw:artifact:remote-worker:build.wasm".to_string()),
            event: CatalogEvent::EntryRegistered {
                urn: "urn:baoclaw:artifact:remote-worker:build.wasm".to_string(),
                category: IndexCategory::Artifact,
                path: "build.wasm".to_string(),
                size_bytes: 4096,
                content_sha256: None,
                origin_node: None,
                agent_id: None,
                team_id: None,
                perspective: None,
                attested: None,
                min_viewer_tier: None,
            },
            origin_node: Some("urn:baoclaw:node:remote-box".to_string()),
            hop_count: 1,
            correlation_id: Some("corr-abc".to_string()),
        };

        bus.publish_foreign(foreign_envelope);

        let env2 = rx.recv().await.unwrap();
        assert_eq!(env2.seq, 999);
        assert_eq!(env2.source_project, "remote-worker");
        assert_eq!(
            env2.origin_node.as_deref(),
            Some("urn:baoclaw:node:remote-box")
        );
        assert_eq!(env2.hop_count, 1);
        assert_eq!(env2.correlation_id.as_deref(), Some("corr-abc"));
    }
}
