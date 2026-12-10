// Hermetic regression tests for issue #918:
// - Project scoping on approval & via `set_projects` / `format_allowed_projects`
// - Actionable project denial hint when `allowed_projects` is empty
// - Dialable inbound endpoint reconstruction from `HandshakeHello.listen_port`

use kervan_core::engine::catalog::event_bus::{CatalogEventEnvelope, FleetEventBus};
use kervan_core::engine::catalog::store::CatalogEvent;
use kervan_core::mesh::{
    establish_in_memory_session_pair, evaluate_inbound_hello, format_allowed_projects,
    format_project_denial_hint, HandshakeHello, HandshakeOutcome, MeshClient, MeshEventBridge,
    MeshFrame, MeshFrameType, MeshPeer, MeshSubscriptionFilter, MeshTransportServer, NodeIdentity,
    PeerRegistry, TrustTier, WireScrubber, EVENT_BUS_STREAM_ID,
};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::RwLock;

fn bump_mtime(path: &std::path::Path, offset_secs: u64) {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open for mtime bump");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(offset_secs);
    file.set_times(std::fs::FileTimes::new().set_modified(later))
        .expect("set mtime");
}

#[test]
fn test_peer_registry_reload_and_set_projects() {
    let dir = TempDir::new().expect("TempDir");
    let path = dir.path().join("mesh_peers.json");

    let mut daemon_reg = PeerRegistry::load_or_create(&path).expect("Create daemon reg");
    let mut cli_reg = PeerRegistry::load_or_create(&path).expect("Load cli reg");

    assert!(!daemon_reg.reload_if_modified().expect("reload check"));

    let peer = MeshPeer {
        node_id: "node_alpha_1234".to_string(),
        node_urn: "urn:kervan:node:node_alpha_1234".to_string(),
        alias: "alpha-worker".to_string(),
        public_key_base64: "a2V5LWFscGhh".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec!["192.168.1.100:4242".to_string()],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    cli_reg.pin_peer(peer.clone()).expect("CLI pin peer");
    bump_mtime(&path, 2);

    assert!(daemon_reg.reload_if_modified().expect("reload check"));
    assert_eq!(
        format_allowed_projects(
            &daemon_reg
                .get_peer("node_alpha_1234")
                .unwrap()
                .allowed_projects
        ),
        "none (deny-all)"
    );
    assert!(format_project_denial_hint(&peer).contains("kervan mesh set-projects alpha-worker"));

    // Scope projects via registry and verify reload sees it
    cli_reg
        .set_projects(
            "alpha-worker",
            vec![
                "  proj-a ".to_string(),
                "proj-b".to_string(),
                "proj-a".to_string(),
            ],
        )
        .expect("CLI set projects");
    bump_mtime(&path, 4);
    assert!(daemon_reg.reload_if_modified().expect("reload check"));
    let updated = daemon_reg.get_peer("node_alpha_1234").unwrap();
    assert_eq!(updated.allowed_projects, vec!["proj-a", "proj-b"]);
    assert!(updated.allows_project("proj-a"));
    assert!(!updated.allows_project("proj-c"));
    assert!(format_project_denial_hint(updated).is_empty());

    // Set wildcard then reset to deny-all
    cli_reg
        .set_projects("alpha-worker", vec!["*".to_string()])
        .expect("wildcard");
    assert!(cli_reg
        .get_peer("node_alpha_1234")
        .unwrap()
        .allows_project("anything"));
    cli_reg.set_projects("alpha-worker", vec![]).expect("clear");
    assert!(!cli_reg
        .get_peer("node_alpha_1234")
        .unwrap()
        .allows_project("proj-a"));
}

#[test]
fn inbound_first_encounter_uses_hello_listen_port_not_ephemeral_source_port() {
    let dir = TempDir::new().expect("tempdir");
    let reg = PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("reg");
    let id = NodeIdentity::generate(Some("laptop".to_string()));
    let (_, static_pub) = id.derive_noise_static_keypair();
    let ephemeral_remote: SocketAddr = "192.168.1.44:54321".parse().unwrap();

    // When listen_port is present, inbound peer stores <peer_ip>:<listen_port>.
    let hello_with_port =
        HandshakeHello::create_with_listen_port(&id, &static_pub, Some(7100)).unwrap();
    let (candidate, first) =
        evaluate_inbound_hello(&hello_with_port, &reg, ephemeral_remote, &static_pub).unwrap();
    assert!(first);
    assert_eq!(candidate.endpoints, vec!["192.168.1.44:7100".to_string()]);
    assert!(candidate.allowed_projects.is_empty());

    // When listen_port is absent (e.g. one-shot client without a listener), never
    // record the dead ephemeral source port.
    let hello_no_port = HandshakeHello::create(&id, &static_pub).unwrap();
    let (candidate_no_port, _) =
        evaluate_inbound_hello(&hello_no_port, &reg, ephemeral_remote, &static_pub).unwrap();
    assert!(candidate_no_port.endpoints.is_empty());
}

#[tokio::test]
async fn approve_consent_with_projects_and_reconnect_over_recorded_endpoint() {
    let dir_a = TempDir::new().expect("dir_a");
    let dir_b = TempDir::new().expect("dir_b");
    let id_a = NodeIdentity::generate(Some("peer-a".to_string()));
    let id_b = NodeIdentity::generate(Some("peer-b".to_string()));
    let reg_a = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir_a.path().join("peers.json")).unwrap(),
    ));
    let reg_b = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir_b.path().join("peers.json")).unwrap(),
    ));

    let mesh_cfg = kervan_core::config::MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };
    let server_a = MeshTransportServer::start(
        id_a.clone(),
        reg_a.clone(),
        &mesh_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("start A");
    let server_b = MeshTransportServer::start(
        id_b.clone(),
        reg_b.clone(),
        &mesh_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("start B");

    // A dials B advertising A's own listener port.
    let ep_b = server_b.local_addr.to_string();
    let outcome = MeshClient::connect_stream_with_listen_port(
        &ep_b,
        &id_a,
        reg_a.clone(),
        Some(server_a.local_addr.port()),
    )
    .await
    .expect("connect");
    let cand_b = match outcome.0 {
        HandshakeOutcome::Quarantined { candidate_peer, .. } => candidate_peer,
        _ => panic!("expected quarantine"),
    };
    reg_a.write().await.pin_peer(cand_b).expect("pin B on A");

    tokio::time::sleep(Duration::from_millis(40)).await;
    let pending_b = server_b.list_pending().await;
    assert_eq!(pending_b.len(), 1);
    // Recorded endpoint on B is A's listener port, NOT ephemeral source port.
    let expected_ep_a = format!("127.0.0.1:{}", server_a.local_addr.port());
    assert_eq!(
        pending_b[0].candidate_peer.endpoints,
        vec![expected_ep_a.clone()]
    );

    // Approve on B with explicit project scope via Consent Gate.
    let pinned = server_b
        .approve_consent_with_projects(
            &id_a.node_id,
            TrustTier::Worker,
            Some(vec!["repo-one".to_string()]),
        )
        .await
        .expect("approve with projects");
    assert_eq!(pinned.allowed_projects, vec!["repo-one"]);
    assert!(pinned.allows_project("repo-one"));
    assert!(!pinned.allows_project("other"));

    // B can dial A using the recorded endpoint from the first encounter.
    let dial_back = MeshClient::connect(&pinned.endpoints[0], &id_b, reg_b.clone())
        .await
        .expect("dial back A on recorded listener endpoint");
    assert!(matches!(dial_back, HandshakeOutcome::Established(_)));

    // And set_peer_projects updates the pinned peer cleanly.
    let rescoped = server_b
        .set_peer_projects("peer-a", vec!["*".to_string()])
        .await
        .expect("set_peer_projects")
        .expect("found");
    assert_eq!(rescoped.allowed_projects, vec!["*"]);

    server_a.shutdown();
    server_b.shutdown();
}

#[tokio::test]
async fn live_event_bridge_enforces_set_projects_revocation_and_grant_without_reconnect() {
    let dir_a = TempDir::new().expect("dir_a");
    let id_a = NodeIdentity::generate(Some("node-a".to_string()));
    let id_b = NodeIdentity::generate(Some("node-b".to_string()));
    let (session_b_on_a, session_a_on_b) = establish_in_memory_session_pair(&id_a, &id_b);

    let mut reg = PeerRegistry::load_or_create(dir_a.path().join("peers.json")).unwrap();
    reg.pin_peer(session_b_on_a.remote_peer.clone()).unwrap();
    let reg_lock = Arc::new(RwLock::new(reg));

    let bus_a = Arc::new(FleetEventBus::new(16));
    let mut bus_rx = bus_a.subscribe();
    let bridge_a = MeshEventBridge::start(id_a.clone(), Arc::clone(&bus_a), reg_lock.clone());

    let session_b_arc = Arc::new(session_b_on_a);
    let (tx_to_b, mut rx_from_a) = tokio::sync::mpsc::channel(16);
    bridge_a
        .register_peer_channel(
            id_b.node_id.clone(),
            Arc::clone(&session_b_arc),
            tx_to_b,
            MeshSubscriptionFilter::all(),
        )
        .await;
    // Drain the initial SubscriptionFilter and EventSyncRequest setup frames.
    while tokio::time::timeout(Duration::from_millis(50), rx_from_a.recv())
        .await
        .is_ok()
    {}

    let ev = CatalogEvent::EntryInvalidated {
        urn: "urn:kervan:artifact:secret-proj:spec".to_string(),
        reason: "test".to_string(),
    };

    // 1. Initially wildcard ("*") -> outbound EventBroadcast forwarded.
    bus_a.publish("secret-proj", ev.clone());
    let first = tokio::time::timeout(Duration::from_millis(200), rx_from_a.recv())
        .await
        .expect("wildcard peer must receive event before revocation")
        .expect("frame");
    assert_eq!(first.frame_type, MeshFrameType::EventBroadcast);

    // 2. Revoke via live `set_projects(..., [])` WITHOUT reconnecting.
    reg_lock
        .write()
        .await
        .set_projects(&id_b.node_id, vec![])
        .unwrap();
    bus_a.publish("secret-proj", ev.clone());
    assert!(
        tokio::time::timeout(Duration::from_millis(120), rx_from_a.recv())
            .await
            .is_err(),
        "revoked peer must NOT receive secret-proj event on existing session"
    );
    while bus_rx.try_recv().is_ok() {} // drain local publishes before inbound check
    let inbound_frame = |seq: u64| {
        let env = CatalogEventEnvelope {
            seq,
            timestamp: 100 + seq,
            source_project: "secret-proj".to_string(),
            urn: None,
            event: ev.clone(),
            origin_node: Some(id_b.node_urn.clone()),
            hop_count: 0,
            correlation_id: None,
        };
        MeshFrame::new(
            EVENT_BUS_STREAM_ID,
            MeshFrameType::EventBroadcast,
            session_a_on_b
                .encrypt(&serde_json::to_vec(&env).unwrap())
                .unwrap(),
        )
    };
    bridge_a
        .handle_inbound_frame(&id_b.node_id, &session_b_arc, inbound_frame(10))
        .await
        .unwrap();
    assert!(
        bus_rx.try_recv().is_err(),
        "revoked peer must NOT inject secret-proj event inbound"
    );

    // 3. Re-grant via `set_projects(..., ["secret-proj"])` WITHOUT reconnecting.
    reg_lock
        .write()
        .await
        .set_projects(&id_b.node_id, vec!["secret-proj".to_string()])
        .unwrap();
    bus_a.publish("secret-proj", ev.clone());
    assert!(
        tokio::time::timeout(Duration::from_millis(200), rx_from_a.recv())
            .await
            .is_ok(),
        "re-granted peer must resume receiving events without reconnect"
    );
    while bus_rx.try_recv().is_ok() {}
    bridge_a
        .handle_inbound_frame(&id_b.node_id, &session_b_arc, inbound_frame(11))
        .await
        .unwrap();
    assert!(
        bus_rx.try_recv().is_ok(),
        "re-granted peer must resume inbound delivery without reconnect"
    );

    bridge_a.shutdown();
}

/// The daemon path persists on a blocking worker after releasing the registry
/// lock, then refreshes and revalidates the shared in-memory registry.
#[tokio::test]
async fn daemon_set_peer_projects_persists_and_revalidates() {
    let dir = TempDir::new().expect("TempDir");
    let path = dir.path().join("mesh_peers.json");
    let mut reg = PeerRegistry::load_or_create(&path).expect("create registry");
    let peer = MeshPeer {
        node_id: "node_scope_daemon".to_string(),
        node_urn: "urn:kervan:node:node_scope_daemon".to_string(),
        alias: "scope-daemon".to_string(),
        public_key_base64: "a2V5LXNjb3Bl".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    reg.pin_peer(peer.clone()).expect("pin peer");
    let config = kervan_core::config::MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };
    let server = MeshTransportServer::start(
        NodeIdentity::generate(Some("local".to_string())),
        reg,
        &config,
        Arc::new(WireScrubber::new(&[])),
    )
    .await
    .expect("start transport");

    let updated = server
        .set_peer_projects("scope-daemon", vec!["proj-a".to_string()])
        .await
        .expect("set projects")
        .expect("peer found");
    assert_eq!(updated.allowed_projects, vec!["proj-a"]);
    let on_disk = PeerRegistry::load_or_create(&path).expect("reload registry");
    assert_eq!(
        on_disk
            .get_peer(&peer.node_id)
            .expect("persisted peer")
            .allowed_projects,
        vec!["proj-a"]
    );
    assert_eq!(
        server
            .state
            .registry
            .read()
            .await
            .get_peer(&peer.node_id)
            .expect("shared peer"),
        &updated
    );
    server.shutdown();
}

fn pinned_peer(id: &NodeIdentity, alias: &str, tier: TrustTier) -> MeshPeer {
    MeshPeer {
        node_id: id.node_id.clone(),
        node_urn: id.node_urn.clone(),
        alias: alias.to_string(),
        public_key_base64: id.public_key_base64.clone(),
        trust_tier: tier,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec![],
        last_seen_seq: 0,
    }
}

#[test]
fn handshake_rejection_errors_sanitize_peer_alias() {
    // A crafted alias must not survive into NoiseError text, which the
    // transport/discovery paths interpolate into log lines (#997): the
    // hello alias is unsigned, and a pinned alias was stored raw.
    let evil = "evil\n[mesh] forged\u{001b}[31m";
    let remote: SocketAddr = "192.168.1.44:54321".parse().unwrap();

    // BlockedKey: denylisted identity key, alias carried from the hello.
    let dir = TempDir::new().expect("tempdir");
    let mut reg = PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("reg");
    let id = NodeIdentity::generate(Some("laptop".to_string()));
    let (_, static_pub) = id.derive_noise_static_keypair();
    reg.pin_peer(pinned_peer(&id, evil, TrustTier::Worker))
        .expect("pin peer");
    reg.block_peer(&id.node_id, None).expect("block peer");
    let mut hello = HandshakeHello::create(&id, &static_pub).expect("hello");
    hello.alias = evil.to_string();
    let text = evaluate_inbound_hello(&hello, &reg, remote, &static_pub)
        .unwrap_err()
        .to_string();
    assert!(
        !text.contains('\n') && !text.contains('\u{001b}'),
        "{text:?}"
    );
    assert!(text.contains("evil[mesh] forged[31m"), "{text:?}");

    // BlockedPeer: pinned-but-Untrusted peer, alias carried from the registry.
    let dir = TempDir::new().expect("tempdir");
    let mut reg = PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("reg");
    let id = NodeIdentity::generate(Some("laptop".to_string()));
    let (_, static_pub) = id.derive_noise_static_keypair();
    reg.pin_peer(pinned_peer(&id, evil, TrustTier::Untrusted))
        .expect("pin peer");
    let hello = HandshakeHello::create(&id, &static_pub).expect("hello");
    let text = evaluate_inbound_hello(&hello, &reg, remote, &static_pub)
        .unwrap_err()
        .to_string();
    assert!(
        !text.contains('\n') && !text.contains('\u{001b}'),
        "{text:?}"
    );
    assert!(text.contains("evil[mesh] forged[31m"), "{text:?}");
}

#[test]
fn project_denial_hint_sanitizes_peer_alias() {
    let id = NodeIdentity::generate(Some("laptop".to_string()));
    let peer = pinned_peer(&id, "evil\n[mesh] forged\u{001b}", TrustTier::Worker);
    let hint = format_project_denial_hint(&peer);
    assert!(
        !hint.contains('\n') && !hint.contains('\u{001b}'),
        "{hint:?}"
    );
    assert!(hint.contains("set-projects evil[mesh] forged"), "{hint:?}");
}
