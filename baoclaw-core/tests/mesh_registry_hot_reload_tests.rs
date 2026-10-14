// Integration tests for Issue #108:
// Mesh registry hot-reload and external mutation synchronization.

use baoclaw_core::mesh::{mesh_state_paths, MeshPeer, NodeIdentity, PeerRegistry, TrustTier};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::RwLock;

fn sample_peer(node_id: &str, alias: &str, tier: TrustTier) -> MeshPeer {
    MeshPeer {
        node_id: node_id.to_string(),
        node_urn: format!("urn:baoclaw:node:{node_id}"),
        alias: alias.to_string(),
        public_key_base64: "dGVzdC1rZXk=".to_string(),
        trust_tier: tier,
        endpoints: vec!["127.0.0.1:4242".to_string()],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec!["*".to_string()],
        last_seen_seq: 0,
    }
}

#[tokio::test]
async fn test_daemon_registry_observes_external_cli_pin() {
    let temp_home = TempDir::new().expect("temp_home");
    let (_, peers_path) = mesh_state_paths(temp_home.path());

    // Daemon loads initial empty registry
    let daemon_reg = PeerRegistry::load_or_create(&peers_path).expect("daemon reg init");
    let reg_arc = Arc::new(RwLock::new(daemon_reg));

    // Verify initially empty
    {
        let reg = reg_arc.read().await;
        assert_eq!(reg.list_approved().len(), 0);
    }

    // CLI loads registry from disk and pins a new peer
    let mut cli_reg = PeerRegistry::load_or_create(&peers_path).expect("cli reg load");
    let peer = sample_peer("peer_beta_42", "beta-worker", TrustTier::Worker);
    cli_reg.pin_peer(peer).expect("cli pin peer");

    // Daemon triggers reload_if_modified
    let modified = {
        let mut reg = reg_arc.write().await;
        reg.reload_if_modified().expect("reload check")
    };
    assert!(modified, "Daemon must observe modification on disk");

    // Daemon now sees the pinned peer without restart
    {
        let reg = reg_arc.read().await;
        assert_eq!(reg.list_approved().len(), 1);
        let found = reg.get_peer("peer_beta_42").expect("peer found in daemon");
        assert_eq!(found.alias, "beta-worker");
        assert_eq!(found.trust_tier, TrustTier::Worker);
    }
}

#[tokio::test]
async fn test_external_tier_change_and_unpin_observed() {
    let temp_home = TempDir::new().expect("temp_home");
    let (_, peers_path) = mesh_state_paths(temp_home.path());

    let mut daemon_reg = PeerRegistry::load_or_create(&peers_path).expect("daemon reg init");
    let peer = sample_peer("peer_gamma_99", "gamma-worker", TrustTier::Worker);
    daemon_reg.pin_peer(peer).expect("daemon pin");
    let reg_arc = Arc::new(RwLock::new(daemon_reg));

    // CLI updates tier to Admin
    let mut cli_reg = PeerRegistry::load_or_create(&peers_path).expect("cli load");
    cli_reg
        .set_tier("gamma-worker", TrustTier::Admin)
        .expect("cli set tier");

    // Daemon reloads
    {
        let mut reg = reg_arc.write().await;
        let reloaded = reg.reload_if_modified().expect("reload check");
        assert!(reloaded);
        assert_eq!(
            reg.get_peer("peer_gamma_99").unwrap().trust_tier,
            TrustTier::Admin
        );
    }

    // CLI removes (unpins) peer
    cli_reg.unpin_peer("peer_gamma_99").expect("cli unpin");

    // Daemon reloads and observes removal
    {
        let mut reg = reg_arc.write().await;
        let reloaded = reg.reload_if_modified().expect("reload check");
        assert!(reloaded);
        assert_eq!(reg.list_approved().len(), 0);
        assert!(reg.get_peer("peer_gamma_99").is_none());
    }
}

#[tokio::test]
async fn test_background_watcher_hot_reloads_registry() {
    let temp_home = TempDir::new().expect("temp_home");
    let (id_path, peers_path) = mesh_state_paths(temp_home.path());

    let _identity =
        NodeIdentity::load_or_create(&id_path, Some("watcher-node".into())).expect("node identity");
    let daemon_reg = PeerRegistry::load_or_create(&peers_path).expect("daemon reg init");
    let reg_arc = Arc::new(RwLock::new(daemon_reg));

    // Spawn 100ms polling watcher simulating main.rs background task
    let watcher_reg = Arc::clone(&reg_arc);
    let watcher_handle = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(50));
        for _ in 0..40 {
            interval.tick().await;
            let mut reg = watcher_reg.write().await;
            let _ = reg.reload_if_modified();
        }
    });

    // CLI writes a peer to disk externally
    let mut cli_reg = PeerRegistry::load_or_create(&peers_path).expect("cli load");
    let peer = sample_peer("peer_delta_77", "delta-worker", TrustTier::Director);
    cli_reg.pin_peer(peer).expect("cli pin");

    // Wait for watcher to pick up change within 1 second
    let mut observed = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let reg = reg_arc.read().await;
        if reg.get_peer("peer_delta_77").is_some() {
            observed = true;
            assert_eq!(
                reg.get_peer("peer_delta_77").unwrap().trust_tier,
                TrustTier::Director
            );
            break;
        }
    }

    watcher_handle.abort();
    assert!(
        observed,
        "Daemon background watcher must observe external registry pin without restart"
    );
}

#[test]
fn test_interleaved_writers_never_corrupt_registry_file() {
    let temp_home = TempDir::new().expect("temp_home");
    let (_, peers_path) = mesh_state_paths(temp_home.path());

    // Two concurrent writers on separate registry instances, reload-before-mutate.
    let mut handles = Vec::new();
    for writer in 0..2 {
        let path = peers_path.clone();
        handles.push(std::thread::spawn(move || {
            let mut reg = PeerRegistry::load_or_create(&path).expect("writer reg");
            for i in 0..50 {
                let _ = reg.reload_if_modified();
                let peer = sample_peer(
                    &format!("node_{writer}_{i}"),
                    &format!("w{writer}-{i}"),
                    TrustTier::Worker,
                );
                reg.pin_peer(peer).expect("pin");
            }
        }));
    }
    for h in handles {
        h.join().expect("writer thread");
    }

    // The file must remain parseable and hold a well-formed snapshot.
    let final_reg = PeerRegistry::load_or_create(&peers_path).expect("final reg parses");
    let peers = final_reg.list_peers();
    assert!(!peers.is_empty(), "registry must retain at least one peer");
    for peer in peers {
        assert!(!peer.node_id.is_empty());
        assert_eq!(peer.node_urn, format!("urn:baoclaw:node:{}", peer.node_id));
    }
}
