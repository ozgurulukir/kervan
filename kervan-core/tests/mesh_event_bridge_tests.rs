// Hermetic Multi-Instance Tests for Plan 23C:
// Distributed Fleet Event Bus Bridge & Reactive State Federation

use kervan_core::config::MeshConfig;
use kervan_core::engine::catalog::entry::IndexCategory;
use kervan_core::engine::catalog::event_bus::{CatalogEventEnvelope, FleetEventBus};
use kervan_core::engine::catalog::federation::FederatedCatalog;
use kervan_core::engine::catalog::store::{CatalogEvent, CatalogStore};
use kervan_core::engine::projects::ProjectRegistry;
use kervan_core::mesh::{
    establish_in_memory_session_pair, DedupRingBuffer, EventCatchupSync, MeshClient,
    MeshEventBridge, MeshFrame, MeshFrameType, MeshPeer, MeshStreamRouter, MeshSubscriptionFilter,
    MeshTransportServer, NodeIdentity, PeerRegistry, TrustTier, WireScrubber, EVENT_BUS_STREAM_ID,
    MAX_HOPS,
};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::RwLock;

#[tokio::test]
async fn test_event_bridge_anti_echo_and_hop_limit() {
    let dir = TempDir::new().unwrap();
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap(),
    ));

    let id_a = NodeIdentity::generate(Some("bridge-node-alpha".to_string()));
    let bus_a = Arc::new(FleetEventBus::new(64));
    let bridge_a = MeshEventBridge::start(id_a.clone(), bus_a.clone(), reg);

    let mut rx = bus_a.subscribe();

    let id_remote = NodeIdentity::generate(Some("remote-peer".to_string()));
    let (session_local, session_remote) = establish_in_memory_session_pair(&id_a, &id_remote);

    // 1. Anti-Echo: Inbound event originating from self must be dropped
    let echo_envelope = CatalogEventEnvelope {
        seq: 1,
        timestamp: 1000,
        source_project: "billing-service".to_string(),
        urn: Some("urn:kervan:artifact:billing-service:invoice.pdf".to_string()),
        event: CatalogEvent::EntryRemoved {
            urn: "urn:kervan:artifact:billing-service:invoice.pdf".to_string(),
        },
        origin_node: Some(id_a.node_urn.clone()),
        hop_count: 1,
        correlation_id: None,
    };

    let echo_frame = MeshFrame::new(
        EVENT_BUS_STREAM_ID,
        MeshFrameType::EventBroadcast,
        session_remote
            .encrypt(&serde_json::to_vec(&echo_envelope).unwrap())
            .unwrap(),
    );

    bridge_a
        .handle_inbound_frame(&id_remote.node_id, &session_local, echo_frame)
        .await
        .unwrap();

    assert!(
        rx.try_recv().is_err(),
        "Self-originating echo event must be dropped"
    );

    // 2. Hop Ceiling: Inbound event with hop_count >= MAX_HOPS must be dropped
    let exhausted_envelope = CatalogEventEnvelope {
        seq: 2,
        timestamp: 1000,
        source_project: "billing-service".to_string(),
        urn: Some("urn:kervan:artifact:billing-service:invoice.pdf".to_string()),
        event: CatalogEvent::EntryRemoved {
            urn: "urn:kervan:artifact:billing-service:invoice.pdf".to_string(),
        },
        origin_node: Some(id_remote.node_urn.clone()),
        hop_count: MAX_HOPS,
        correlation_id: None,
    };

    let exhausted_frame = MeshFrame::new(
        EVENT_BUS_STREAM_ID,
        MeshFrameType::EventBroadcast,
        session_remote
            .encrypt(&serde_json::to_vec(&exhausted_envelope).unwrap())
            .unwrap(),
    );

    bridge_a
        .handle_inbound_frame(&id_remote.node_id, &session_local, exhausted_frame)
        .await
        .unwrap();

    assert!(
        rx.try_recv().is_err(),
        "Exhausted hop count envelope must be dropped"
    );

    // 3. Valid foreign event passes through to local bus
    let valid_envelope = CatalogEventEnvelope {
        seq: 3,
        timestamp: 1000,
        source_project: "billing-service".to_string(),
        urn: Some("urn:kervan:artifact:billing-service:invoice.pdf".to_string()),
        event: CatalogEvent::EntryRegistered {
            urn: "urn:kervan:artifact:billing-service:invoice.pdf".to_string(),
            category: IndexCategory::Artifact,
            path: "invoices/2026-10.pdf".to_string(),
            size_bytes: 4096,
            content_sha256: None,
            origin_node: None,
            agent_id: None,
            team_id: None,
            perspective: None,
            attested: None,
            min_viewer_tier: None,
        },
        origin_node: Some(id_remote.node_urn.clone()),
        hop_count: 1,
        correlation_id: None,
    };

    let valid_frame = MeshFrame::new(
        EVENT_BUS_STREAM_ID,
        MeshFrameType::EventBroadcast,
        session_remote
            .encrypt(&serde_json::to_vec(&valid_envelope).unwrap())
            .unwrap(),
    );

    bridge_a
        .handle_inbound_frame(&id_remote.node_id, &session_local, valid_frame)
        .await
        .unwrap();

    let received = rx
        .try_recv()
        .expect("Valid foreign event must reach the bus");
    assert_eq!(received.seq, 3);
    assert_eq!(received.origin_node, Some(id_remote.node_urn.clone()));

    bridge_a.shutdown();
}

#[test]
fn test_dedup_ring_buffer_comprehensive() {
    let mut dedup = DedupRingBuffer::new(16);
    assert_eq!(dedup.capacity(), 16);
    assert!(dedup.is_empty());

    // Ingest 16 events
    for seq in 1..=16 {
        assert!(dedup.check_and_record("node-alpha", seq));
    }
    assert_eq!(dedup.len(), 16);

    // Any duplicate among the 16 must be dropped
    assert!(!dedup.check_and_record("node-alpha", 1));
    assert!(!dedup.check_and_record("node-alpha", 16));

    // Pushing the 17th evicts the oldest (seq 1)
    assert!(dedup.check_and_record("node-alpha", 17));
    assert_eq!(dedup.len(), 16);

    // seq 1 is no longer in the cache, so it is treated as fresh again
    assert!(dedup.check_and_record("node-alpha", 1));

    // Cross-node isolation: same seq from node-beta is fresh
    assert!(dedup.check_and_record("node-beta", 17));
}

#[test]
fn test_mesh_subscription_filter_matrix() {
    let envelope = CatalogEventEnvelope {
        seq: 1,
        timestamp: 500,
        source_project: "payment-gateway".to_string(),
        urn: Some("urn:kervan:artifact:payment-gateway:receipt.json".to_string()),
        event: CatalogEvent::EntryRegistered {
            urn: "urn:kervan:artifact:payment-gateway:receipt.json".to_string(),
            category: IndexCategory::Artifact,
            path: "receipt.json".to_string(),
            size_bytes: 256,
            content_sha256: None,
            origin_node: None,
            agent_id: None,
            team_id: None,
            perspective: None,
            attested: None,
            min_viewer_tier: None,
        },
        origin_node: Some("urn:kervan:node:node-origin".to_string()),
        hop_count: 0,
        correlation_id: None,
    };

    // Filter 1: Wildcard matches everything
    let f_all = MeshSubscriptionFilter::all();
    assert!(f_all.matches(&envelope));

    // Filter 2: Matching project
    let f_proj = MeshSubscriptionFilter {
        projects: vec!["payment-gateway".to_string()],
        ..Default::default()
    };
    assert!(f_proj.matches(&envelope));

    // Filter 3: Non-matching project
    let f_wrong_proj = MeshSubscriptionFilter {
        projects: vec!["user-auth".to_string()],
        ..Default::default()
    };
    assert!(!f_wrong_proj.matches(&envelope));

    // Filter 4: Matching category
    let f_cat = MeshSubscriptionFilter {
        categories: vec!["artifact".to_string()],
        ..Default::default()
    };
    assert!(f_cat.matches(&envelope));

    // Filter 5: Non-matching category
    let f_wrong_cat = MeshSubscriptionFilter {
        categories: vec!["prompt".to_string(), "skill".to_string()],
        ..Default::default()
    };
    assert!(!f_wrong_cat.matches(&envelope));

    // Filter 6: Matching URN prefix
    let f_urn = MeshSubscriptionFilter {
        urn_prefixes: vec!["urn:kervan:artifact:payment-gateway:".to_string()],
        ..Default::default()
    };
    assert!(f_urn.matches(&envelope));

    // Filter 7: Non-matching URN prefix
    let f_wrong_urn = MeshSubscriptionFilter {
        urn_prefixes: vec!["urn:kervan:skill:".to_string()],
        ..Default::default()
    };
    assert!(!f_wrong_urn.matches(&envelope));
}

#[test]
fn test_partition_catchup_sync_coordinator() {
    let id_a = "urn:kervan:node:cluster-a";
    let bus_b = Arc::new(FleetEventBus::new(32));
    let mut rx = bus_b.subscribe();
    let mut dedup = DedupRingBuffer::new(32);

    let history: Vec<CatalogEventEnvelope> = (1..=5)
        .map(|seq| CatalogEventEnvelope {
            seq,
            timestamp: 100 * seq,
            source_project: "billing".to_string(),
            urn: Some(format!("urn:kervan:artifact:billing:item_{seq}")),
            event: CatalogEvent::EntryRegistered {
                urn: format!("urn:kervan:artifact:billing:item_{seq}"),
                category: IndexCategory::Artifact,
                path: format!("item_{seq}.txt"),
                size_bytes: 100,
                content_sha256: None,
                origin_node: None,
                agent_id: None,
                team_id: None,
                perspective: None,
                attested: None,
                min_viewer_tier: None,
            },
            origin_node: Some(id_a.to_string()),
            hop_count: 0,
            correlation_id: None,
        })
        .collect();

    // Node B requests events since sequence 2
    let req = EventCatchupSync::build_sync_request(
        "urn:kervan:node:cluster-b",
        2,
        MeshSubscriptionFilter::all(),
    );

    let resp = EventCatchupSync::generate_sync_response(id_a, &req, &history);
    assert_eq!(resp.from_seq, 3);
    assert_eq!(resp.to_seq, 5);
    assert_eq!(resp.events.len(), 3);
    assert_eq!(resp.events[0].seq, 3);
    assert_eq!(resp.events[1].seq, 4);
    assert_eq!(resp.events[2].seq, 5);

    // Ingest response into Node B
    let count = EventCatchupSync::ingest_sync_response(&resp, &mut dedup, &bus_b);
    assert_eq!(count, 3);

    // Verify events arrived at Node B's bus
    assert_eq!(rx.try_recv().unwrap().seq, 3);
    assert_eq!(rx.try_recv().unwrap().seq, 4);
    assert_eq!(rx.try_recv().unwrap().seq, 5);

    // Re-ingesting same response drops all duplicate events
    let second_count = EventCatchupSync::ingest_sync_response(&resp, &mut dedup, &bus_b);
    assert_eq!(second_count, 0);
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn test_end_to_end_two_daemon_mesh_event_bridge_zero_disk_writes() {
    let tmp_a = TempDir::new().unwrap();
    let tmp_b = TempDir::new().unwrap();

    let id_a_path = tmp_a.path().join("mesh_identity.json");
    let peers_a_path = tmp_a.path().join("mesh_peers.json");
    let id_b_path = tmp_b.path().join("mesh_identity.json");
    let peers_b_path = tmp_b.path().join("mesh_peers.json");

    let id_a = NodeIdentity::load_or_create(&id_a_path, Some("daemon-node-a".to_string())).unwrap();
    let mut reg_a = PeerRegistry::load_or_create(&peers_a_path).unwrap();

    let id_b = NodeIdentity::load_or_create(&id_b_path, Some("daemon-node-b".to_string())).unwrap();
    let mut reg_b = PeerRegistry::load_or_create(&peers_b_path).unwrap();

    // Mutual pinning
    let peer_b_in_a = MeshPeer {
        node_id: id_b.node_id.clone(),
        node_urn: id_b.node_urn.clone(),
        alias: id_b.alias.clone(),
        public_key_base64: id_b.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    };
    reg_a.pin_peer(peer_b_in_a).unwrap();

    let peer_a_in_b = MeshPeer {
        node_id: id_a.node_id.clone(),
        node_urn: id_a.node_urn.clone(),
        alias: id_a.alias.clone(),
        public_key_base64: id_a.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    };
    reg_b.pin_peer(peer_a_in_b).unwrap();

    let reg_a_lock = Arc::new(RwLock::new(reg_a.clone()));
    let reg_b_lock = Arc::new(RwLock::new(reg_b.clone()));

    // Event buses
    let bus_a = Arc::new(FleetEventBus::new(128));
    let bus_b = Arc::new(FleetEventBus::new(128));

    // Bridges
    let bridge_a = MeshEventBridge::start(id_a.clone(), bus_a.clone(), reg_a_lock.clone());
    let bridge_b = MeshEventBridge::start(id_b.clone(), bus_b.clone(), reg_b_lock.clone());

    // Start Node A's TCP transport server
    let cfg_a = MeshConfig {
        enabled: true,
        node_alias: Some("daemon-node-a".to_string()),
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        discovery_enabled: false,
        ..Default::default()
    };
    let scrubber_a = WireScrubber::new(&[]);
    let server_a = MeshTransportServer::start(id_a.clone(), reg_a, &cfg_a, Arc::new(scrubber_a))
        .await
        .unwrap();
    server_a.set_event_bridge(bridge_a.clone()).await;
    let router_a = MeshStreamRouter::new(id_a.clone(), reg_a_lock.clone(), None, None);
    router_a.set_bridge(bridge_a.clone()).await;
    server_a.set_stream_router(router_a.clone()).await;

    let endpoint_a = server_a.local_addr.to_string();

    // Node B connects to Node A via TCP over authenticated Noise XX
    let (outcome, stream_b_opt) =
        MeshClient::connect_stream(&endpoint_a, &id_b, reg_b_lock.clone())
            .await
            .unwrap();

    let session_b = match outcome {
        kervan_core::mesh::HandshakeOutcome::Established(s) => Arc::new(s),
        kervan_core::mesh::HandshakeOutcome::Quarantined { .. } => {
            panic!("Expected zero-touch established session")
        }
    };

    let stream_b = stream_b_opt.expect("TcpStream on established connection");
    let router_b = MeshStreamRouter::new(id_b.clone(), reg_b_lock.clone(), None, None);
    router_b.set_bridge(bridge_b.clone()).await;
    router_b
        .attach(
            id_a.node_id.clone(),
            session_b,
            stream_b,
            MeshSubscriptionFilter::all(),
        )
        .await;

    // Poll until duplex streams stabilize and bridge peer registration is active
    let start_wait = std::time::Instant::now();
    while bridge_a.stats().await.0 == 0 {
        if start_wait.elapsed() > Duration::from_secs(5) {
            panic!("timed out waiting for bridge_a peer registration");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Set up FederatedCatalog on Node B to test zero-disk-write reactive invalidation
    let b_proj_dir = tmp_b.path().join("local_proj");
    tokio::fs::create_dir_all(b_proj_dir.join(".kervan"))
        .await
        .unwrap();
    let b_cat_file = b_proj_dir.join(".kervan").join("catalog.jsonl");
    let store_b = Arc::new(CatalogStore::open(&b_cat_file).await.unwrap());

    let reg_projects = Arc::new(ProjectRegistry::new_with_path(
        tmp_b.path().join("projects.json"),
    ));
    reg_projects
        .register(
            b_proj_dir.to_string_lossy().to_string(),
            "Local Proj".to_string(),
        )
        .await
        .unwrap();

    let fed_b = Arc::new(
        FederatedCatalog::new(reg_projects)
            .with_local_store("local_proj", (*store_b).clone())
            .with_fleet_bus(bus_b.clone()),
    );
    let _listener_handle = fed_b.clone().spawn_bus_listener();

    // Record baseline disk file count and metadata in Node B's catalog directory
    let files_before = get_dir_files(&b_proj_dir);

    // Node B subscribes to its FleetEventBus to observe bridged event delivery
    let mut rx_b = bus_b.subscribe();

    // Node A publishes a catalog event
    let published_seq = bus_a.publish(
        "remote_service_a",
        CatalogEvent::EntryRegistered {
            urn: "urn:kervan:artifact:remote_service_a:api_spec.yaml".to_string(),
            category: IndexCategory::Artifact,
            path: "specs/api.yaml".to_string(),
            size_bytes: 8192,
            content_sha256: None,
            origin_node: None,
            agent_id: None,
            team_id: None,
            perspective: None,
            attested: None,
            min_viewer_tier: None,
        },
    );
    assert_eq!(published_seq, 1);

    // Node B must receive the event over the mesh bridge
    let received_envelope = tokio::time::timeout(Duration::from_secs(3), rx_b.recv())
        .await
        .expect("Timeout waiting for bridged mesh event")
        .expect("Receive error");

    assert_eq!(received_envelope.seq, 1);
    assert_eq!(
        received_envelope.origin_node,
        Some(id_a.node_urn.clone()),
        "Bridged envelope must preserve originating node URN"
    );
    assert_eq!(
        received_envelope.hop_count, 1,
        "Hop count must increment across the bridge"
    );
    assert_eq!(received_envelope.source_project, "remote_service_a");

    // Allow federation bus listener to process foreign cache eviction
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Strict Zero-Disk-Write Invariant Assertion:
    // Remote events MUST NOT write, append, or create catalog records on Node B's disk!
    let files_after = get_dir_files(&b_proj_dir);
    assert_eq!(
        files_before, files_after,
        "Zero-disk-write violation: remote event must never create or modify files on local disk!"
    );

    // Check stats on both bridges
    let (active_a, fwd_a, _) = bridge_a.stats().await;
    let (active_b, _, recv_b) = bridge_b.stats().await;

    assert_eq!(active_a, 1, "Node A should have 1 active bridge peer");
    assert_eq!(active_b, 1, "Node B should have 1 active bridge peer");
    assert!(fwd_a >= 1, "Node A should have forwarded >= 1 event");
    assert!(recv_b >= 1, "Node B should have received >= 1 event");

    // Clean shutdown
    bridge_a.shutdown();
    bridge_b.shutdown();
    server_a.shutdown();
}

fn get_dir_files(dir: &std::path::Path) -> HashSet<(std::path::PathBuf, u64)> {
    let mut files = HashSet::new();
    let mut queue = vec![dir.to_path_buf()];
    while let Some(current) = queue.pop() {
        if let Ok(entries) = std::fs::read_dir(current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    queue.push(path);
                } else if path.is_file() {
                    if let Ok(meta) = entry.metadata() {
                        files.insert((path, meta.len()));
                    }
                }
            }
        }
    }
    files
}

/// Regression (#644, mirrors the #520 outbound check): an inbound
/// EventBroadcast or catch-up response whose `source_project` the sending
/// peer is not authorized for must not be published into the local fleet
/// bus — tenant-scoped peers cannot inject into another project's stream.
#[tokio::test]
async fn inbound_events_from_unauthorized_project_are_dropped() {
    let dir = TempDir::new().unwrap();
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("mesh_peers.json")).unwrap(),
    ));

    let id_a = NodeIdentity::generate(Some("tenant-node".to_string()));
    let bus_a = Arc::new(FleetEventBus::new(64));
    let bridge_a = MeshEventBridge::start(id_a.clone(), bus_a.clone(), reg);

    let mut rx = bus_a.subscribe();

    let id_remote = NodeIdentity::generate(Some("scoped-peer".to_string()));
    let (mut session_local, session_remote) = establish_in_memory_session_pair(&id_a, &id_remote);

    // Scope the peer to alpha only — the inbound session's trust record is
    // the local pinned registry entry, not anything the sender claims.
    let mut scoped = session_local.remote_peer.clone();
    scoped.allowed_projects = vec!["alpha".to_string()];
    session_local.remote_peer = scoped;

    let envelope_for_beta = CatalogEventEnvelope {
        seq: 1,
        timestamp: 1000,
        source_project: "beta".to_string(),
        urn: Some("urn:kervan:artifact:beta:file".to_string()),
        event: CatalogEvent::EntryRemoved {
            urn: "urn:kervan:artifact:beta:file".to_string(),
        },
        origin_node: Some(id_remote.node_urn.clone()),
        hop_count: 1,
        correlation_id: None,
    };
    let frame = MeshFrame::new(
        EVENT_BUS_STREAM_ID,
        MeshFrameType::EventBroadcast,
        session_remote
            .encrypt(&serde_json::to_vec(&envelope_for_beta).unwrap())
            .unwrap(),
    );
    bridge_a
        .handle_inbound_frame(&id_remote.node_id, &session_local, frame)
        .await
        .unwrap();
    assert!(
        rx.try_recv().is_err(),
        "an alpha-scoped peer must not inject a beta event into the local bus"
    );

    // An alpha event from the same peer still lands.
    let mut envelope_for_alpha = envelope_for_beta;
    envelope_for_alpha.seq = 2;
    envelope_for_alpha.source_project = "alpha".to_string();
    envelope_for_alpha.urn = Some("urn:kervan:artifact:alpha:file".to_string());
    let ok_frame = MeshFrame::new(
        EVENT_BUS_STREAM_ID,
        MeshFrameType::EventBroadcast,
        session_remote
            .encrypt(&serde_json::to_vec(&envelope_for_alpha).unwrap())
            .unwrap(),
    );
    bridge_a
        .handle_inbound_frame(&id_remote.node_id, &session_local, ok_frame)
        .await
        .unwrap();
    let received = rx
        .try_recv()
        .expect("authorized alpha event must be published");
    assert_eq!(received.source_project, "alpha");
}

#[test]
fn test_subscription_filter_matching() {
    let envelope = CatalogEventEnvelope {
        seq: 1,
        timestamp: 100,
        source_project: "billing-service".to_string(),
        urn: Some("urn:kervan:artifact:billing-service:invoice.proto".to_string()),
        event: CatalogEvent::EntryInvalidated {
            urn: "urn:kervan:artifact:billing-service:invoice.proto".to_string(),
            reason: "Version bump".to_string(),
        },
        origin_node: Some("urn:kervan:node:origin-01".to_string()),
        hop_count: 0,
        correlation_id: None,
    };

    assert!(MeshSubscriptionFilter::all().matches(&envelope));
    let p_filter = MeshSubscriptionFilter {
        projects: vec!["billing-service".to_string()],
        ..Default::default()
    };
    assert!(p_filter.matches(&envelope));
    let p_wrong = MeshSubscriptionFilter {
        projects: vec!["auth-service".to_string()],
        ..Default::default()
    };
    assert!(!p_wrong.matches(&envelope));
    let u_filter = MeshSubscriptionFilter {
        urn_prefixes: vec!["urn:kervan:artifact:billing-service:".to_string()],
        ..Default::default()
    };
    assert!(u_filter.matches(&envelope));
    let c_filter = MeshSubscriptionFilter {
        categories: vec!["artifact".to_string()],
        ..Default::default()
    };
    assert!(c_filter.matches(&envelope));
}
