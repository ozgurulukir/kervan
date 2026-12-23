//! Pins for PR #1309 review findings B1/M1 (m2):
//! - B1: an outbound quarantined candidate recorded via
//!   `record_pending_consent` (the same path `scm_mesh_pair` uses) is
//!   resolvable and approvable locally — approve must not NotFound.
//! - M1: `MeshDiscoveryManager::start` returns a STOPPED handle (not
//!   running) for `discovery_enabled=false` and `discovery_mode="disabled"`,
//!   so scan/status gating on `is_running()` can never report "available".

use kervan_core::config::MeshConfig;
use kervan_core::mesh::peers::MeshPeer;
use kervan_core::mesh::{
    MeshDiscoveryManager, MeshTransportServer, NodeIdentity, PeerRegistry, PendingConsentItem,
    TrustTier, WireScrubber,
};
use kervan_core::utils::time::now_secs;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::RwLock;

#[tokio::test]
async fn outbound_recorded_candidate_is_approvable_locally() {
    let dir_a = TempDir::new().unwrap();
    let id_a =
        NodeIdentity::load_or_create(dir_a.path().join("id.json"), Some("node-a".into())).unwrap();
    let reg_a = PeerRegistry::load_or_create(dir_a.path().join("peers.json")).unwrap();
    let cfg = MeshConfig {
        bind_addr: "127.0.0.1".into(),
        listen_port: 0,
        ..Default::default()
    };
    let server_a =
        MeshTransportServer::start(id_a.clone(), reg_a, &cfg, Arc::new(WireScrubber::default()))
            .await
            .unwrap();

    // Fake candidate as the outbound pair path would record it.
    let dir_b = TempDir::new().unwrap();
    let id_b =
        NodeIdentity::load_or_create(dir_b.path().join("id.json"), Some("node-b".into())).unwrap();
    let candidate = MeshPeer {
        node_id: id_b.node_id.clone(),
        node_urn: id_b.node_urn.clone(),
        alias: id_b.alias.clone(),
        public_key_base64: id_b.public_key_base64.clone(),
        trust_tier: TrustTier::Observer,
        endpoints: vec![],
        first_seen_at: 100,
        last_seen_at: 100,
        pinned_at: 100,
        allowed_projects: vec![],
        last_seen_seq: 0,
    };
    server_a
        .state
        .record_pending_consent(PendingConsentItem {
            candidate_peer: candidate.clone(),
            sas_code: "123-456".into(),
            remote_addr: "127.0.0.1:4242".into(),
            created_at: now_secs(),
        })
        .await;

    let pending = server_a.list_pending().await;
    assert_eq!(
        pending.len(),
        1,
        "recorded outbound candidate must be listed"
    );
    // Approve by SAS exactly like the operator following the CLI hint.
    let approved = server_a
        .approve_consent_flexible_with_projects("123-456", TrustTier::Worker, None)
        .await
        .expect("approve recorded candidate");
    assert_eq!(approved.node_id, candidate.node_id);
    assert_eq!(approved.trust_tier, TrustTier::Worker);
    assert!(
        server_a.list_pending().await.is_empty(),
        "approved candidate leaves pending"
    );
}

#[tokio::test]
async fn stopped_discovery_handle_reports_not_running() {
    let dir = TempDir::new().unwrap();
    let identity =
        NodeIdentity::load_or_create(dir.path().join("id.json"), Some("node-x".into())).unwrap();
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
    ));

    for cfg in [
        MeshConfig {
            discovery_enabled: false,
            ..Default::default()
        },
        MeshConfig {
            discovery_enabled: true,
            discovery_mode: "disabled".into(),
            ..Default::default()
        },
    ] {
        let disc = MeshDiscoveryManager::start(identity.clone(), cfg, reg.clone(), None)
            .await
            .unwrap();
        assert!(!disc.is_running(), "stopped handle must not report running");
    }
}

#[test]
fn is_running_state_requires_all_three_conjuncts() {
    assert!(MeshDiscoveryManager::is_running_state(
        true, "passive", true
    ));
    assert!(MeshDiscoveryManager::is_running_state(true, "active", true));
    assert!(!MeshDiscoveryManager::is_running_state(
        false, "passive", true
    ));
    assert!(!MeshDiscoveryManager::is_running_state(
        true, "disabled", true
    ));
    assert!(!MeshDiscoveryManager::is_running_state(
        true, "passive", false
    ));
}

#[tokio::test]
async fn passive_discovery_start_reports_running_when_mdns_binds() {
    let dir = TempDir::new().unwrap();
    let identity =
        NodeIdentity::load_or_create(dir.path().join("id.json"), Some("node-p".into())).unwrap();
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
    ));
    let cfg = MeshConfig {
        discovery_enabled: true,
        discovery_mode: "passive".into(),
        ..Default::default()
    };
    // Sandboxed CI hosts may forbid the mDNS multicast socket bind. Probe the
    // exact dependency operations first so an environmental lack of mDNS is a
    // skip, while a start failure once binding works still fails loudly.
    let daemon = match mdns_sd::ServiceDaemon::new() {
        Ok(daemon) => daemon,
        Err(err) => {
            eprintln!("skipping live mDNS bind pin: ServiceDaemon::new failed: {err}");
            return;
        }
    };
    if daemon.browse(kervan_core::mesh::MESH_SERVICE_TYPE).is_err() {
        let _ = daemon.shutdown();
        eprintln!("skipping live mDNS bind pin: daemon.browse failed in this host");
        return;
    }
    let _ = daemon.shutdown();

    let disc = MeshDiscoveryManager::start(identity, cfg, reg, None)
        .await
        .expect("passive discovery start");
    assert!(
        disc.is_running(),
        "passive discovery handle must report running"
    );
    disc.shutdown();
}
