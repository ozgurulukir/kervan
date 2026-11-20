// Integration tests for Issue #97:
// Mesh state directory resolution, global home invariant, and legacy migration.

use kervan_core::config::MeshConfig;
use kervan_core::mesh::{
    mesh_state_paths, migrate_legacy_mesh_state, migrate_legacy_mesh_state_with_candidates,
    resolve_mesh_state_dir_in, MeshPeer, NodeIdentity, PeerRegistry, TrustTier,
};
use std::fs;
use tempfile::TempDir;

#[test]
fn test_mesh_state_dir_identical_across_different_cwds() {
    let global_home = TempDir::new().expect("global home");
    let cfg = MeshConfig::default();

    // Two different working directories
    let cwd_a = TempDir::new().expect("cwd A");
    let cwd_b = TempDir::new().expect("cwd B");

    // Both resolve to the same global home
    let resolved_a = resolve_mesh_state_dir_in(Some(&cfg), global_home.path());
    let resolved_b = resolve_mesh_state_dir_in(Some(&cfg), global_home.path());

    assert_eq!(resolved_a, global_home.path());
    assert_eq!(resolved_b, global_home.path());

    let (id_a_path, peers_a_path) = mesh_state_paths(&resolved_a);
    let (id_b_path, peers_b_path) = mesh_state_paths(&resolved_b);

    assert_eq!(id_a_path, id_b_path);
    assert_eq!(peers_a_path, peers_b_path);

    // Initializing identity from cwd A
    let identity_a =
        NodeIdentity::load_or_create(&id_a_path, Some("shared-node".to_string())).unwrap();

    // Initializing registry from cwd A and pinning a peer
    let mut reg_a = PeerRegistry::load_or_create(&peers_a_path).unwrap();
    let peer = MeshPeer {
        node_id: "peer-node-1".to_string(),
        node_urn: "urn:kervan:node:peer1".to_string(),
        alias: "worker-1".to_string(),
        public_key_base64: "AAAA".to_string(),
        endpoints: vec!["127.0.0.1:4242".to_string()],
        trust_tier: TrustTier::Worker,
        allowed_projects: vec![],
        first_seen_at: 100,
        last_seen_at: 200,
        pinned_at: 150,
        last_seen_seq: 0,
    };
    reg_a.pin_peer(peer).unwrap();

    // An entity started in cwd B accesses the exact same files
    let identity_b = NodeIdentity::load_or_create(&id_b_path, None).unwrap();
    let reg_b = PeerRegistry::load_or_create(&peers_b_path).unwrap();

    assert_eq!(identity_a.node_id, identity_b.node_id);
    assert_eq!(identity_a.node_urn, identity_b.node_urn);
    assert_eq!(reg_b.list_peers().len(), 1);
    assert_eq!(reg_b.list_peers()[0].alias, "worker-1");

    // Verify cwd directories remained completely untouched (no rogue state files)
    assert!(!cwd_a
        .path()
        .join(".kervan")
        .join("mesh_identity.json")
        .exists());
    assert!(!cwd_b
        .path()
        .join(".kervan")
        .join("mesh_identity.json")
        .exists());
}

#[test]
fn test_mesh_state_dir_explicit_config_override() {
    let global_home = TempDir::new().expect("global home");
    let custom_dir = TempDir::new().expect("custom state dir");

    let cfg = MeshConfig {
        state_dir: Some(custom_dir.path().to_string_lossy().to_string()),
        ..Default::default()
    };

    let resolved = resolve_mesh_state_dir_in(Some(&cfg), global_home.path());
    assert_eq!(resolved, custom_dir.path());
    assert_ne!(resolved, global_home.path());
}

#[test]
fn test_legacy_migration_moves_identity_and_peers_intact() {
    let legacy_cwd = TempDir::new().expect("legacy cwd");
    let legacy_dot = legacy_cwd.path().join(".kervan");
    fs::create_dir_all(&legacy_dot).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&legacy_dot, fs::Permissions::from_mode(0o700)).unwrap();
    }

    let legacy_id_path = legacy_dot.join("mesh_identity.json");
    let legacy_peers_path = legacy_dot.join("mesh_peers.json");

    let original_id =
        NodeIdentity::load_or_create(&legacy_id_path, Some("legacy-node".to_string())).unwrap();
    let mut original_reg = PeerRegistry::load_or_create(&legacy_peers_path).unwrap();
    original_reg
        .pin_peer(MeshPeer {
            node_id: "legacy-peer-id".to_string(),
            node_urn: "urn:kervan:node:legacy-peer".to_string(),
            alias: "legacy-worker".to_string(),
            public_key_base64: "BBBB".to_string(),
            endpoints: vec!["10.0.0.1:4242".to_string()],
            trust_tier: TrustTier::Director,
            allowed_projects: vec![],
            first_seen_at: 10,
            last_seen_at: 20,
            pinned_at: 15,
            last_seen_seq: 1,
        })
        .unwrap();

    let global_home = TempDir::new().expect("global home");
    let (target_id, target_peers) = mesh_state_paths(global_home.path());

    assert!(!target_id.exists());
    assert!(!target_peers.exists());

    // Perform migration
    migrate_legacy_mesh_state_with_candidates(global_home.path(), &[legacy_dot]);

    assert!(target_id.exists());
    assert!(target_peers.exists());

    // Verify migrated data is 100% intact
    let migrated_id = NodeIdentity::load_or_create(&target_id, None).unwrap();
    assert_eq!(migrated_id.node_id, original_id.node_id);
    assert_eq!(migrated_id.alias, "legacy-node");

    let migrated_reg = PeerRegistry::load_or_create(&target_peers).unwrap();
    assert_eq!(migrated_reg.list_peers().len(), 1);
    assert_eq!(migrated_reg.list_peers()[0].alias, "legacy-worker");
    assert_eq!(migrated_reg.list_peers()[0].trust_tier, TrustTier::Director);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode_id = fs::metadata(&target_id).unwrap().permissions().mode() & 0o777;
        let mode_peers = fs::metadata(&target_peers).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_id, 0o600);
        assert_eq!(mode_peers, 0o600);
    }
}

#[test]
fn test_migrate_legacy_mesh_state_never_reads_process_cwd() {
    struct CwdGuard(std::path::PathBuf);
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }
    static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = CWD_LOCK.lock().unwrap();

    let planted_cwd = TempDir::new().expect("planted cwd");
    let planted_dot = planted_cwd.path().join(".kervan");
    fs::create_dir_all(&planted_dot).unwrap();
    NodeIdentity::load_or_create(planted_dot.join("mesh_identity.json"), None).unwrap();
    PeerRegistry::load_or_create(planted_dot.join("mesh_peers.json")).unwrap();

    let global_home = TempDir::new().expect("global home");
    let _guard = CwdGuard(std::env::current_dir().unwrap());
    std::env::set_current_dir(planted_cwd.path()).unwrap();
    migrate_legacy_mesh_state(global_home.path());
    // Guard will automatically restore cwd on exit or unwind

    let (target_id, target_peers) = mesh_state_paths(global_home.path());
    assert!(!target_id.exists());
    assert!(!target_peers.exists());
}

#[test]
fn test_migrate_legacy_mesh_state_uses_home_workspace_source() {
    let global_home = TempDir::new().expect("global home");
    let workspace_dot =
        kervan_core::engine::session_persistence::default_home_workspace_dir_in(global_home.path())
            .join(".kervan");
    fs::create_dir_all(&workspace_dot).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&workspace_dot, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let original =
        NodeIdentity::load_or_create(workspace_dot.join("mesh_identity.json"), None).unwrap();
    PeerRegistry::load_or_create(workspace_dot.join("mesh_peers.json")).unwrap();

    migrate_legacy_mesh_state(global_home.path());

    let (target_id, target_peers) = mesh_state_paths(global_home.path());
    let migrated = NodeIdentity::load_or_create(&target_id, None).unwrap();
    assert_eq!(migrated.node_id, original.node_id);
    assert!(target_peers.exists());
}
