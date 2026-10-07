use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::entry::{IndexCategory, IndexEntry};
use super::store::CatalogEvent;

/// Broadcast envelope containing a catalog mutation and fleet routing metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEventEnvelope {
    pub seq: u64,
    pub timestamp: u64,
    pub source_project: String,
    pub urn: Option<String>,
    pub event: CatalogEvent,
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
}

impl FleetEventBus {
    /// Create a new FleetEventBus with the given broadcast buffer capacity.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(16));
        Self {
            tx,
            seq_counter: AtomicU64::new(1),
        }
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
        };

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
            },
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
        };
        assert!(f_matching.matches(&inv_envelope));
        assert!(!f_wrong_cat.matches(&inv_envelope));
    }
}
