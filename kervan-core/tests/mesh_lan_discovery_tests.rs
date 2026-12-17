// Hermetic Integration Tests for Plan 23B:
// Local Network Zero-Conf Peer Discovery & Pairing Protocol

use kervan_core::config::MeshConfig;
use kervan_core::mesh::{
    compute_sas_code, DiscoveryBeaconPayload, MeshDiscoveryManager, MeshPeer, MeshTransportServer,
    NodeIdentity, PeerRegistry, TrustTier, WireScrubber,
};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use tokio::sync::RwLock;

fn current_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[test]
fn test_discovery_beacon_signature_and_replay_protection() {
    let id_a = NodeIdentity::generate(Some("beacon-node-a".to_string()));
    let id_b = NodeIdentity::generate(Some("beacon-node-b".to_string()));

    let caps = vec!["linux-x86_64".to_string(), "rust".to_string()];
    let beacon =
        DiscoveryBeaconPayload::create(&id_a, 4242, &caps).expect("Create discovery beacon");

    assert_eq!(beacon.node_id, id_a.node_id);
    assert_eq!(beacon.alias, "beacon-node-a");
    assert_eq!(beacon.port, 4242);
    assert_eq!(beacon.caps, caps);

    // Verification against authentic beacon payload succeeds
    assert!(beacon.verify(None).is_ok());

    // Tampered node_id leaves node_urn bound to the original key: the
    // #1020 URN binding rejects it as Format before signature checks.
    let mut tampered = beacon.clone();
    tampered.node_id = id_b.node_id.clone();
    let err = tampered
        .verify(None)
        .expect_err("Should fail verification on tampered node_id");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // Rewriting node_urn consistently with the tampered node_id passes
    // the binding check but still fails cryptographic verification:
    // the signature was made over the original identity.
    let mut forged = beacon.clone();
    forged.node_id = id_b.node_id.clone();
    forged.node_urn = id_b.node_urn.clone();
    let err = forged
        .verify(None)
        .expect_err("Should fail verification on forged identity");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);

    // Replay attack / stale beacon detection: beacon older than 60s
    let mut stale_beacon = beacon.clone();
    stale_beacon.ts = current_timestamp_secs().saturating_sub(120);
    let stale_err = stale_beacon
        .verify(None)
        .expect_err("Stale beacon must be rejected");
    assert_eq!(stale_err.kind(), std::io::ErrorKind::TimedOut);

    // Future-skewed beacon detection (>60s in the future)
    let mut future_beacon = beacon;
    future_beacon.ts = current_timestamp_secs() + 120;
    let future_err = future_beacon
        .verify(None)
        .expect_err("Future skewed beacon must be rejected");
    assert_eq!(future_err.kind(), std::io::ErrorKind::TimedOut);
}

#[tokio::test]
async fn test_discovered_peer_pairing_state_and_alias_lookup() {
    let dir = TempDir::new().expect("TempDir");
    let registry_path = dir.path().join("mesh_peers.json");
    let registry = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(&registry_path).expect("Registry"),
    ));

    let config = MeshConfig {
        enabled: true,
        discovery_enabled: false, // passive/in-memory unit test
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let id_local = NodeIdentity::generate(Some("local-operator".to_string()));
    let manager = MeshDiscoveryManager::start(id_local, config, registry, None)
        .await
        .expect("Start discovery manager");

    let node_id_remote =
        "11223344556677889900aabbccddeeff11223344556677889900aabbccddeeff".to_string();
    let node_urn_remote = format!("urn:kervan:node:{node_id_remote}");

    // Discovered for the first time
    manager
        .process_discovered_peer(
            node_id_remote.clone(),
            node_urn_remote.clone(),
            "target-gpu-worker".to_string(),
            vec!["192.168.1.120:4242".to_string()],
            vec!["cuda".to_string(), "docker".to_string()],
        )
        .await;

    let discovered = manager.list_discovered().await;
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].alias, "target-gpu-worker");
    assert!(!discovered[0].is_pinned);
    assert!(!discovered[0].is_blocked);

    // Lookup by alias (case-insensitive)
    // #1197: identifier resolution is Result<Option<_>, _> — ambiguity is an
    // error, a missing peer is None; neither may be treated as a found peer.
    let found_by_alias = manager
        .find_discovered("TARGET-GPU-WORKER")
        .await
        .unwrap()
        .expect("alias lookup");
    assert_eq!(found_by_alias.node_id, node_id_remote);

    // Lookup by partial hex prefix (>= 8 chars)
    let found_by_prefix = manager
        .find_discovered("11223344")
        .await
        .unwrap()
        .expect("prefix lookup");
    assert_eq!(found_by_prefix.alias, "target-gpu-worker");

    // Lookup by URN
    let found_by_urn = manager
        .find_discovered(&node_urn_remote)
        .await
        .unwrap()
        .expect("URN lookup");
    assert_eq!(found_by_urn.node_urn, node_urn_remote);

    // Update with another endpoint
    manager
        .process_discovered_peer(
            node_id_remote.clone(),
            node_urn_remote.clone(),
            "target-gpu-worker".to_string(),
            vec!["10.0.0.5:4242".to_string()],
            vec!["cuda".to_string(), "docker".to_string()],
        )
        .await;

    let updated = manager
        .find_discovered("target-gpu-worker")
        .await
        .unwrap()
        .expect("updated peer");
    assert_eq!(updated.endpoints.len(), 2);
    assert_eq!(updated.endpoints[0], "10.0.0.5:4242");
    assert!(updated
        .endpoints
        .contains(&"192.168.1.120:4242".to_string()));
    assert!(updated.endpoints.contains(&"10.0.0.5:4242".to_string()));

    manager.shutdown();
}

#[tokio::test]
async fn test_first_encounter_consent_gate_and_approval_transition() {
    let dir = TempDir::new().expect("TempDir");
    let registry_path = dir.path().join("mesh_peers.json");
    let registry = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(&registry_path).expect("Registry"),
    ));

    let id_a = NodeIdentity::generate(Some("coordinator-node".to_string()));
    let id_b = NodeIdentity::generate(Some("new-satellite".to_string()));

    let config = MeshConfig {
        enabled: true,
        discovery_enabled: false,
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let manager = MeshDiscoveryManager::start(id_a, config, registry.clone(), None)
        .await
        .expect("Start discovery manager");

    // Node B is discovered via LAN
    manager
        .process_discovered_peer(
            id_b.node_id.clone(),
            id_b.node_urn.clone(),
            id_b.alias.clone(),
            vec!["192.168.1.88:5150".to_string()],
            vec!["rust".to_string()],
        )
        .await;

    // Verify unapproved state
    let unapproved = manager
        .find_discovered(&id_b.alias)
        .await
        .unwrap()
        .expect("unapproved peer");
    assert!(!unapproved.is_pinned);

    // Operator pins Node B
    let peer_entry = MeshPeer {
        node_id: id_b.node_id.clone(),
        node_urn: id_b.node_urn.clone(),
        alias: id_b.alias.clone(),
        public_key_base64: id_b.public_key_base64.clone(),
        trust_tier: TrustTier::Worker,
        endpoints: vec!["192.168.1.88:5150".to_string()],
        first_seen_at: current_timestamp_secs(),
        last_seen_at: current_timestamp_secs(),
        pinned_at: current_timestamp_secs(),
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    registry
        .write()
        .await
        .pin_peer(peer_entry)
        .expect("Pin peer");

    // Subsequent discovery event acknowledges pinned state
    manager
        .process_discovered_peer(
            id_b.node_id.clone(),
            id_b.node_urn.clone(),
            id_b.alias.clone(),
            vec!["192.168.1.88:5150".to_string()],
            vec!["rust".to_string()],
        )
        .await;

    let approved = manager
        .find_discovered(&id_b.alias)
        .await
        .unwrap()
        .expect("approved peer");
    assert!(approved.is_pinned);

    manager.shutdown();
}

#[tokio::test]
async fn test_zero_touch_auto_reconnect_for_pinned_peer() {
    let dir_a = TempDir::new().expect("TempDir A");
    let dir_b = TempDir::new().expect("TempDir B");

    let id_a = NodeIdentity::generate(Some("auto-node-a".to_string()));
    let id_b = NodeIdentity::generate(Some("auto-node-b".to_string()));

    let mut reg_a = PeerRegistry::load_or_create(dir_a.path().join("mesh_peers.json")).unwrap();
    let mut reg_b = PeerRegistry::load_or_create(dir_b.path().join("mesh_peers.json")).unwrap();

    // Mutual pre-pinning (already trusted LAN cluster)
    reg_a
        .pin_peer(MeshPeer {
            node_id: id_b.node_id.clone(),
            node_urn: id_b.node_urn.clone(),
            alias: id_b.alias.clone(),
            public_key_base64: id_b.public_key_base64.clone(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: current_timestamp_secs(),
            last_seen_at: current_timestamp_secs(),
            pinned_at: current_timestamp_secs(),
            allowed_projects: vec![],
            last_seen_seq: 0,
        })
        .unwrap();

    reg_b
        .pin_peer(MeshPeer {
            node_id: id_a.node_id.clone(),
            node_urn: id_a.node_urn.clone(),
            alias: id_a.alias.clone(),
            public_key_base64: id_a.public_key_base64.clone(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: current_timestamp_secs(),
            last_seen_at: current_timestamp_secs(),
            pinned_at: current_timestamp_secs(),
            allowed_projects: vec![],
            last_seen_seq: 0,
        })
        .unwrap();

    // Start Node B's transport server on loopback port 0
    let config_b = MeshConfig {
        enabled: true,
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };
    let scrubber_b = WireScrubber::new(&[]);
    let srv_b = MeshTransportServer::start(id_b.clone(), reg_b, &config_b, Arc::new(scrubber_b))
        .await
        .expect("Start Server B");
    let srv_b_addr = srv_b.local_addr;

    // Start Node A's transport server and discovery manager
    let config_a = MeshConfig {
        enabled: true,
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        discovery_enabled: false,
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };
    let scrubber_a = WireScrubber::new(&[]);
    let srv_a = Arc::new(
        MeshTransportServer::start(id_a.clone(), reg_a, &config_a, Arc::new(scrubber_a))
            .await
            .expect("Start Server A"),
    );

    let manager_a = MeshDiscoveryManager::start(
        id_a,
        config_a,
        srv_a.state.registry.clone(),
        Some(srv_a.clone()),
    )
    .await
    .expect("Start Manager A");

    // Node A processes discovery event for Node B with its bound port
    manager_a
        .process_discovered_peer(
            id_b.node_id.clone(),
            id_b.node_urn.clone(),
            id_b.alias.clone(),
            vec![format!("127.0.0.1:{}", srv_b_addr.port())],
            vec!["rust".to_string()],
        )
        .await;

    // Wait briefly for background zero-touch auto-connect to complete Noise XX handshake
    let mut established = false;
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if srv_a
            .state
            .active_sessions
            .read()
            .await
            .contains_key(&id_b.node_id)
        {
            established = true;
            break;
        }
    }

    assert!(
        established,
        "Node A must zero-touch auto-connect to pinned Node B upon discovery"
    );

    manager_a.shutdown();
}

#[tokio::test]
async fn test_blocked_peer_ignored_during_discovery() {
    let dir = TempDir::new().expect("TempDir");
    let registry_path = dir.path().join("mesh_peers.json");
    let mut reg = PeerRegistry::load_or_create(&registry_path).expect("Registry");

    let id_a = NodeIdentity::generate(Some("firewall-node".to_string()));
    let id_rogue = NodeIdentity::generate(Some("rogue-spammer".to_string()));

    // Block rogue node by adding it as Untrusted
    reg.pin_peer(MeshPeer {
        node_id: id_rogue.node_id.clone(),
        node_urn: id_rogue.node_urn.clone(),
        alias: id_rogue.alias.clone(),
        public_key_base64: id_rogue.public_key_base64.clone(),
        trust_tier: TrustTier::Untrusted,
        endpoints: vec![],
        first_seen_at: current_timestamp_secs(),
        last_seen_at: current_timestamp_secs(),
        pinned_at: current_timestamp_secs(),
        allowed_projects: vec![],
        last_seen_seq: 0,
    })
    .expect("Pin rogue node");

    let registry = Arc::new(RwLock::new(reg));
    let config = MeshConfig {
        enabled: true,
        discovery_enabled: false,
        discovery_mode: "disabled".to_string(),
        ..Default::default()
    };

    let manager = MeshDiscoveryManager::start(id_a, config, registry, None)
        .await
        .expect("Start discovery manager");

    manager
        .process_discovered_peer(
            id_rogue.node_id.clone(),
            id_rogue.node_urn.clone(),
            id_rogue.alias.clone(),
            vec!["192.168.1.200:4242".to_string()],
            vec!["malicious".to_string()],
        )
        .await;

    let found = manager
        .find_discovered("rogue-spammer")
        .await
        .unwrap()
        .expect("blocked peer");
    assert!(found.is_blocked);

    manager.shutdown();
}

#[test]
fn test_sas_pin_code_generation_consistency() {
    let hash_a = [0x42u8; 32];
    let hash_b = [0x42u8; 32];
    let hash_c = [0x99u8; 32];

    let code_a = compute_sas_code(&hash_a);
    let code_b = compute_sas_code(&hash_b);
    let code_c = compute_sas_code(&hash_c);

    assert_eq!(code_a, code_b);
    assert_ne!(code_a, code_c);
    assert_eq!(code_a.len(), 7);
    assert_eq!(code_a.chars().nth(3), Some('-'));
    let parts: Vec<&str> = code_a.split('-').collect();
    assert_eq!(parts.len(), 2);
    assert!(parts[0].chars().all(|c| c.is_ascii_digit()));
    assert!(parts[1].chars().all(|c| c.is_ascii_digit()));
}
