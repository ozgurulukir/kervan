// Integration tests for Issue #109:
// Mesh discovery scan reachability verification & bounded TCP probe.

use baoclaw_core::config::MeshConfig;
use baoclaw_core::mesh::discovery::{probe_endpoint, MeshDiscoveryManager};
use baoclaw_core::mesh::{NodeIdentity, PeerRegistry, ReachabilityStatus};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::RwLock;

#[tokio::test]
async fn test_probe_endpoint_open_vs_closed() {
    // 1. Open socket listener
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind open");
    let open_addr = listener.local_addr().expect("local addr").to_string();

    let open_res = probe_endpoint(&open_addr, Duration::from_millis(500)).await;
    assert!(open_res, "Probe against active listener must succeed");

    // 2. Closed socket (bind then drop immediately)
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind temp");
    let closed_addr = closed_listener
        .local_addr()
        .expect("local addr")
        .to_string();
    drop(closed_listener);

    let closed_res = probe_endpoint(&closed_addr, Duration::from_millis(500)).await;
    assert!(!closed_res, "Probe against closed socket must fail");
}

#[tokio::test]
async fn test_scan_with_probe_annotates_reachability() {
    let dir = TempDir::new().expect("TempDir");
    let registry_path = dir.path().join("mesh_peers.json");
    let registry = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(&registry_path).expect("Registry"),
    ));

    let config = MeshConfig {
        enabled: true,
        discovery_enabled: false,
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let id_local = NodeIdentity::generate(Some("local-probe-node".to_string()));
    let manager = MeshDiscoveryManager::start(id_local, config, registry, None)
        .await
        .expect("Start discovery manager");

    // Live endpoint listener
    let live_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind live");
    let live_ep = live_listener.local_addr().unwrap().to_string();

    // Dead endpoint (closed)
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind dead");
    let dead_ep = dead_listener.local_addr().unwrap().to_string();
    drop(dead_listener);

    // Register live peer
    manager
        .process_discovered_peer(
            "node_live_01".to_string(),
            "urn:baoclaw:node:live01".to_string(),
            "peer-live".to_string(),
            vec![live_ep.clone()],
            vec!["rust".to_string()],
        )
        .await;

    // Register dead peer
    manager
        .process_discovered_peer(
            "node_dead_02".to_string(),
            "urn:baoclaw:node:dead02".to_string(),
            "peer-dead".to_string(),
            vec![dead_ep.clone()],
            vec!["rust".to_string()],
        )
        .await;

    // Execute scan with TCP connect probe
    let results = manager.scan_with_probe(true, Some(500)).await;
    assert_eq!(results.len(), 2);

    let live_peer = results
        .iter()
        .find(|p| p.node_id == "node_live_01")
        .unwrap();
    assert_eq!(
        live_peer.reachability,
        ReachabilityStatus::VerifiedReachable
    );
    assert_eq!(live_peer.reachable_endpoint, Some(live_ep));
    assert!(live_peer.last_verified_at.is_some());

    let dead_peer = results
        .iter()
        .find(|p| p.node_id == "node_dead_02")
        .unwrap();
    assert_eq!(dead_peer.reachability, ReachabilityStatus::Unreachable);
    assert_eq!(dead_peer.reachable_endpoint, None);
    assert!(dead_peer.last_verified_at.is_some());
}

#[tokio::test]
async fn test_scan_without_probe_leaves_unchecked() {
    let dir = TempDir::new().expect("TempDir");
    let registry_path = dir.path().join("mesh_peers.json");
    let registry = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(&registry_path).expect("Registry"),
    ));

    let config = MeshConfig {
        enabled: true,
        discovery_enabled: false,
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let id_local = NodeIdentity::generate(Some("local-node".to_string()));
    let manager = MeshDiscoveryManager::start(id_local, config, registry, None)
        .await
        .expect("Start discovery");

    manager
        .process_discovered_peer(
            "node_cached_03".to_string(),
            "urn:baoclaw:node:cached03".to_string(),
            "peer-cached".to_string(),
            vec!["127.0.0.1:55555".to_string()],
            vec![],
        )
        .await;

    // Scan with probe = false returns instant unchecked records
    let results = manager.scan_with_probe(false, None).await;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].reachability, ReachabilityStatus::Unchecked);
    assert_eq!(results[0].last_verified_at, None);
}

#[tokio::test]
async fn test_scan_multi_endpoint_fallback() {
    let dir = TempDir::new().expect("TempDir");
    let registry_path = dir.path().join("mesh_peers.json");
    let registry = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(&registry_path).expect("Registry"),
    ));

    let config = MeshConfig {
        enabled: true,
        discovery_enabled: false,
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let id_local = NodeIdentity::generate(Some("local-fallback-node".to_string()));
    let manager = MeshDiscoveryManager::start(id_local, config, registry, None)
        .await
        .expect("Start discovery");

    // First endpoint is dead
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_ep = dead_listener.local_addr().unwrap().to_string();
    drop(dead_listener);

    // Second endpoint is live
    let live_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live_ep = live_listener.local_addr().unwrap().to_string();

    manager
        .process_discovered_peer(
            "node_multi_04".to_string(),
            "urn:baoclaw:node:multi04".to_string(),
            "peer-multi".to_string(),
            vec![dead_ep, live_ep.clone()],
            vec![],
        )
        .await;

    let results = manager.scan_with_probe(true, Some(500)).await;
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].reachability,
        ReachabilityStatus::VerifiedReachable
    );
    assert_eq!(results[0].reachable_endpoint, Some(live_ep));
}
