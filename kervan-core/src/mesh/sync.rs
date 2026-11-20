// Event Catchup Synchronization & Partition Recovery (Plan 23C)
//
// Invariant: When an authenticated session is restored after a network partition,
// nodes exchange high-water mark sequence coordinates and synchronize missed
// events without full-catalog retransmission or foreign disk pollution.

use super::bridge::MeshSubscriptionFilter;
use super::dedup::DedupRingBuffer;
use crate::engine::catalog::event_bus::{CatalogEventEnvelope, FleetEventBus};
use serde::{Deserialize, Serialize};

/// Request sent by a reconnecting node to synchronize missed event history.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventSyncRequest {
    pub origin_node: String,
    pub since_seq: u64,
    pub filter: MeshSubscriptionFilter,
}

/// Batch response containing sequential missing events for catch-up replay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EventSyncResponse {
    pub origin_node: String,
    pub from_seq: u64,
    pub to_seq: u64,
    pub events: Vec<CatalogEventEnvelope>,
}

/// Helper coordinator for event catch-up generation and ingestion.
pub struct EventCatchupSync;

impl EventCatchupSync {
    /// Constructs a synchronization request starting after `since_seq`.
    pub fn build_sync_request(
        origin_node: impl Into<String>,
        since_seq: u64,
        filter: MeshSubscriptionFilter,
    ) -> EventSyncRequest {
        EventSyncRequest {
            origin_node: origin_node.into(),
            since_seq,
            filter,
        }
    }

    /// Evaluates an `EventSyncRequest` against a historical buffer and generates an `EventSyncResponse`.
    pub fn generate_sync_response<'a>(
        origin_node: impl Into<String>,
        request: &EventSyncRequest,
        history: impl IntoIterator<Item = &'a CatalogEventEnvelope>,
    ) -> EventSyncResponse {
        Self::generate_sync_response_for_peer(origin_node, request, history, None)
    }

    /// Evaluates an `EventSyncRequest` against a historical buffer and generates an `EventSyncResponse`,
    /// enforcing tenant boundary restrictions for `peer` (#520).
    pub fn generate_sync_response_for_peer<'a>(
        origin_node: impl Into<String>,
        request: &EventSyncRequest,
        history: impl IntoIterator<Item = &'a CatalogEventEnvelope>,
        peer: Option<&super::peers::MeshPeer>,
    ) -> EventSyncResponse {
        let mut matching_events = Vec::new();
        let mut min_seq = u64::MAX;
        let mut max_seq = 0u64;

        for env in history {
            if env.seq > request.since_seq
                && request.filter.matches(env)
                && peer.is_none_or(|p| p.allows_project(&env.source_project))
            {
                if env.seq < min_seq {
                    min_seq = env.seq;
                }
                if env.seq > max_seq {
                    max_seq = env.seq;
                }
                matching_events.push(env.clone());
            }
        }

        if matching_events.is_empty() {
            min_seq = request.since_seq;
            max_seq = request.since_seq;
        }

        EventSyncResponse {
            origin_node: origin_node.into(),
            from_seq: min_seq,
            to_seq: max_seq,
            events: matching_events,
        }
    }

    /// Ingests a batch of caught-up events, updating deduplication and publishing to the local bus.
    pub fn ingest_sync_response(
        response: &EventSyncResponse,
        dedup: &mut DedupRingBuffer,
        bus: &FleetEventBus,
    ) -> usize {
        let mut ingested = 0;
        for env in &response.events {
            let origin = env.origin_node.as_deref().unwrap_or(&response.origin_node);
            if dedup.check_and_record(origin, env.seq) {
                bus.publish_foreign(env.clone());
                ingested += 1;
            }
        }
        ingested
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::IndexCategory;
    use crate::engine::catalog::store::CatalogEvent;

    #[test]
    fn test_sync_request_and_response_lifecycle() {
        let filter = MeshSubscriptionFilter {
            projects: vec!["core-lib".to_string()],
            ..Default::default()
        };

        let request = EventCatchupSync::build_sync_request("urn:kervan:node:node-a", 10, filter);
        assert_eq!(request.since_seq, 10);

        let history = vec![
            CatalogEventEnvelope {
                seq: 9,
                timestamp: 100,
                source_project: "core-lib".to_string(),
                urn: Some("urn:kervan:artifact:core-lib:a.rs".to_string()),
                event: CatalogEvent::EntryRemoved {
                    urn: "urn:kervan:artifact:core-lib:a.rs".to_string(),
                },
                origin_node: Some("urn:kervan:node:node-a".to_string()),
                hop_count: 0,
                correlation_id: None,
            },
            CatalogEventEnvelope {
                seq: 11,
                timestamp: 101,
                source_project: "core-lib".to_string(),
                urn: Some("urn:kervan:artifact:core-lib:b.rs".to_string()),
                event: CatalogEvent::EntryRegistered {
                    urn: "urn:kervan:artifact:core-lib:b.rs".to_string(),
                    category: IndexCategory::Artifact,
                    path: "b.rs".to_string(),
                    size_bytes: 512,
                    content_sha256: None,
                    origin_node: None,
                    agent_id: None,
                    team_id: None,
                    perspective: None,
                    attested: None,
                    min_viewer_tier: None,
                },
                origin_node: Some("urn:kervan:node:node-a".to_string()),
                hop_count: 0,
                correlation_id: None,
            },
            CatalogEventEnvelope {
                seq: 12,
                timestamp: 102,
                source_project: "other-repo".to_string(), // Filtered out by project
                urn: Some("urn:kervan:artifact:other-repo:c.rs".to_string()),
                event: CatalogEvent::EntryRemoved {
                    urn: "urn:kervan:artifact:other-repo:c.rs".to_string(),
                },
                origin_node: Some("urn:kervan:node:node-a".to_string()),
                hop_count: 0,
                correlation_id: None,
            },
        ];

        let response =
            EventCatchupSync::generate_sync_response("urn:kervan:node:node-a", &request, &history);

        assert_eq!(response.events.len(), 1);
        assert_eq!(response.events[0].seq, 11);
        assert_eq!(response.from_seq, 11);
        assert_eq!(response.to_seq, 11);

        let mut dedup = DedupRingBuffer::new(32);
        let bus = FleetEventBus::new(32);
        let mut rx = bus.subscribe();

        let ingested = EventCatchupSync::ingest_sync_response(&response, &mut dedup, &bus);
        assert_eq!(ingested, 1);

        let received = rx.try_recv().expect("Event on bus");
        assert_eq!(received.seq, 11);

        // Ingesting again is deduplicated
        let ingested_dup = EventCatchupSync::ingest_sync_response(&response, &mut dedup, &bus);
        assert_eq!(ingested_dup, 0);
    }

    #[test]
    fn test_sync_with_wrapped_vecdeque_history() {
        use std::collections::VecDeque;

        let mut deque = VecDeque::with_capacity(3);
        // Fill and pop to force ring wrapping
        for seq in 1..=5 {
            if deque.len() >= 3 {
                deque.pop_front();
            }
            deque.push_back(CatalogEventEnvelope {
                seq,
                timestamp: 100 * seq,
                source_project: "proj".to_string(),
                urn: None,
                event: CatalogEvent::EntryRemoved {
                    urn: format!("urn:kervan:artifact:proj:{seq}"),
                },
                origin_node: Some("urn:kervan:node:node-x".to_string()),
                hop_count: 0,
                correlation_id: None,
            });
        }

        let request = EventCatchupSync::build_sync_request(
            "urn:kervan:node:node-y",
            3,
            MeshSubscriptionFilter::all(),
        );

        let response = EventCatchupSync::generate_sync_response(
            "urn:kervan:node:node-x",
            &request,
            deque.iter(),
        );

        // deque contains seq 3, 4, 5. Since request is since_seq=3, events 4 and 5 must be returned
        assert_eq!(response.events.len(), 2);
        assert_eq!(response.events[0].seq, 4);
        assert_eq!(response.events[1].seq, 5);
        assert_eq!(response.from_seq, 4);
        assert_eq!(response.to_seq, 5);
    }
}
