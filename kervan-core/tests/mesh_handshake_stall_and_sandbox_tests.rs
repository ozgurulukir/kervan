// Hermetic Multi-Instance Tests for Issue #96:
// Mesh handshake stall resolution, timeouts, lifecycle tracing, and sandbox default gate.

use futures::{SinkExt, StreamExt};
use kervan_core::config::MeshConfig;
use kervan_core::mesh::{
    ensure_sandbox_dir, resolve_mesh_state_dir, resolve_remote_worktree_base,
    resolve_remote_worktree_base_in, HandshakeOutcome, MeshClient, MeshFrame, MeshFrameCodec,
    MeshFrameType, MeshPeer, MeshTransportServer, NodeIdentity, PeerRegistry, TrustTier,
    WireScrubber,
};
#[cfg(unix)]
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;
use tokio_util::codec::Framed;

#[tokio::test]
async fn test_pinned_peer_handshake_registers_active_sessions_on_both_sides() {
    let dir_a = TempDir::new().expect("TempDir A");
    let dir_b = TempDir::new().expect("TempDir B");

    let id_a = NodeIdentity::load_or_create(
        dir_a.path().join("identity.json"),
        Some("node-a".to_string()),
    )
    .expect("Identity A");
    let mut reg_a =
        PeerRegistry::load_or_create(dir_a.path().join("peers.json")).expect("Registry A");

    let id_b = NodeIdentity::load_or_create(
        dir_b.path().join("identity.json"),
        Some("node-b".to_string()),
    )
    .expect("Identity B");
    let mut reg_b =
        PeerRegistry::load_or_create(dir_b.path().join("peers.json")).expect("Registry B");

    // Pre-pin Node B on Node A as Worker
    let peer_b = MeshPeer {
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
    reg_a.pin_peer(peer_b).expect("Pin B on A");

    // Pre-pin Node A on Node B as Worker
    let peer_a = MeshPeer {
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
    reg_b.pin_peer(peer_a).expect("Pin A on B");

    let reg_a_shared = Arc::new(RwLock::new(reg_a));
    let reg_b_shared = Arc::new(RwLock::new(reg_b));

    let mesh_cfg = MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };

    let server_b = MeshTransportServer::start(
        id_b.clone(),
        reg_b_shared.clone(),
        &mesh_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("Start server B");

    let server_a = MeshTransportServer::start(
        id_a.clone(),
        reg_a_shared.clone(),
        &mesh_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("Start server A");

    let endpoint_b = server_b.local_addr.to_string();

    // Node A connects to Node B
    let outcome = MeshClient::connect_stream(&endpoint_b, &id_a, reg_a_shared)
        .await
        .expect("Handshake should complete successfully");

    match outcome {
        (HandshakeOutcome::Established(session_a), Some(_stream)) => {
            // Register on initiator side (as discovery auto-connect does)
            server_a
                .state
                .active_sessions
                .write()
                .await
                .insert(id_b.node_id.clone(), Arc::new(session_a));
        }
        _ => panic!("Expected Established handshake outcome for pinned peers"),
    }

    // Wait a brief tick for responder background task to insert session
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Verify BOTH sides registered active_sessions
    assert!(
        server_b
            .state
            .active_sessions
            .read()
            .await
            .contains_key(&id_a.node_id),
        "Server B (responder) must contain active session for Node A"
    );
    assert!(
        server_a
            .state
            .active_sessions
            .read()
            .await
            .contains_key(&id_b.node_id),
        "Server A (initiator) must contain active session for Node B"
    );
}

#[tokio::test]
async fn test_stalled_responder_handshake_self_terminates_mid_flight() {
    let dir_b = TempDir::new().expect("TempDir B");
    let id_b = NodeIdentity::load_or_create(
        dir_b.path().join("identity.json"),
        Some("node-b".to_string()),
    )
    .expect("Identity B");
    let reg_b = PeerRegistry::load_or_create(dir_b.path().join("peers.json")).expect("Registry B");

    let mesh_cfg = MeshConfig {
        bind_addr: "127.0.0.1".to_string(),
        listen_port: 0,
        ..Default::default()
    };

    let server_b = MeshTransportServer::start(
        id_b.clone(),
        reg_b,
        &mesh_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("Start server B");

    let endpoint_b = server_b.local_addr.to_string();

    // Connect raw TCP stream and send msg1, receive msg2, then stall (don't send msg3)
    let stream = TcpStream::connect(&endpoint_b).await.expect("Connect TCP");
    let mut framed = Framed::new(stream, MeshFrameCodec::pre_auth());

    let id_mock = NodeIdentity::generate(Some("mock-initiator".to_string()));
    let mut initiator =
        kervan_core::mesh::noise::build_initiator(&id_mock).expect("build initiator");

    let mut msg1_buf = [0u8; 1024];
    let len1 = initiator
        .write_message(&[], &mut msg1_buf)
        .expect("write msg1");
    framed
        .send(MeshFrame::new(
            0,
            MeshFrameType::Handshake,
            msg1_buf[..len1].to_vec(),
        ))
        .await
        .expect("Send msg1");

    // Receive msg2
    let frame2 = framed.next().await.expect("Frame 2").expect("Ok frame 2");
    assert_eq!(frame2.frame_type, MeshFrameType::Handshake);

    // NOW STALL: Hold the connection open, but send nothing.
    // The server handler must self-terminate with step timeout (10s <= 30s limit).
    let start = Instant::now();
    // Wait for the remote server to close the connection or timeout
    let next_result = framed.next().await;
    let elapsed = start.elapsed();

    // Server should have timed out and closed the connection
    assert!(
        elapsed >= Duration::from_secs(9),
        "Handler must wait for step timeout (expected >= 9s, elapsed: {elapsed:?})"
    );
    assert!(
        elapsed <= Duration::from_secs(20),
        "Handler must self-terminate within reasonable bound <= 20s (elapsed: {elapsed:?})"
    );
    assert!(
        next_result.is_none() || next_result.unwrap().is_err(),
        "Server should drop connection after timeout"
    );

    // No half-open zombie session registered
    assert!(server_b.state.active_sessions.read().await.is_empty());
    assert!(server_b.state.pending_consent.read().await.is_empty());
}

#[tokio::test]
async fn test_stalled_initiator_handshake_self_terminates_on_hung_server() {
    // Start raw listener that accepts but never sends msg2
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Bind listener");
    let local_addr = listener.local_addr().expect("local addr");

    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            // Read msg1 then hang
            let mut framed = Framed::new(stream, MeshFrameCodec::pre_auth());
            let _ = framed.next().await;
            // Sleep past the step timeout
            tokio::time::sleep(Duration::from_secs(25)).await;
        }
    });

    let dir = TempDir::new().expect("TempDir");
    let id_a =
        NodeIdentity::load_or_create(dir.path().join("identity.json"), Some("node-a".to_string()))
            .expect("Identity A");
    let reg_a = PeerRegistry::load_or_create(dir.path().join("peers.json")).expect("Registry A");
    let reg_a_shared = Arc::new(RwLock::new(reg_a));

    let start = Instant::now();
    let result = MeshClient::connect_stream(&local_addr.to_string(), &id_a, reg_a_shared).await;
    let elapsed = start.elapsed();

    assert!(
        result.is_err(),
        "Initiator should time out when server does not respond with msg2"
    );
    let err = result.err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        elapsed >= Duration::from_secs(9),
        "Initiator must respect step timeout (expected >= 9s, elapsed: {elapsed:?})"
    );
    assert!(
        elapsed <= Duration::from_secs(20),
        "Initiator must terminate within reasonable bound <= 20s (elapsed: {elapsed:?})"
    );
}

#[test]
fn test_sandbox_default_resolution_knob_override_and_lazy_creation() {
    let temp = TempDir::new().unwrap();
    let home = temp.path();

    // 1. Default resolution: when unset, resolves to ~/.kervan/mesh/worktrees under home
    let default_base = resolve_remote_worktree_base_in(None, home);
    assert_eq!(default_base, home.join("mesh").join("worktrees"));

    // 2. Explicit knob override. Derive from an absolute temp path: a POSIX
    // literal is not absolute on Windows, where the override is refused by
    // the #1197 absolute-only rule.
    let custom = temp.path().join("custom-sandboxes");
    let custom = custom.to_str().expect("absolute UTF-8 temp path");
    let override_base = resolve_remote_worktree_base_in(Some(custom), home);
    assert_eq!(override_base, PathBuf::from(custom));

    // 3. Lazy creation: directory does not exist prior to first use
    assert!(!default_base.exists());
    ensure_sandbox_dir(&default_base).expect("Lazy creation succeeds");
    assert!(default_base.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(&default_base).expect("Metadata");
        let mode = metadata.permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "Permissions must be 0700, got {:o}", mode);
    }

    // 4. Idempotent on existing dir
    ensure_sandbox_dir(&default_base).expect("Subsequent call succeeds");
}

#[test]
fn test_no_code_path_resolves_sandbox_or_mesh_state_from_cwd() {
    let temp_home = TempDir::new().unwrap();
    let temp_cwd = TempDir::new().unwrap();

    // Point home to temp_home
    let resolved_sandbox = resolve_remote_worktree_base_in(None, temp_home.path());
    let resolved_state =
        kervan_core::mesh::state::resolve_mesh_state_dir_in(None, temp_home.path());

    // Neither sandbox base nor mesh state may reside under temp_cwd
    assert!(
        !resolved_sandbox.starts_with(temp_cwd.path()),
        "Sandbox base must never resolve relative to cwd"
    );
    assert!(
        !resolved_state.starts_with(temp_cwd.path()),
        "Mesh state must never resolve relative to cwd"
    );

    assert!(resolved_sandbox.starts_with(temp_home.path()));
    assert!(resolved_state.starts_with(temp_home.path()));

    let default_sandbox = resolve_remote_worktree_base(None);
    let default_state = resolve_mesh_state_dir(None);
    assert!(!default_sandbox.as_os_str().is_empty());
    assert!(!default_state.as_os_str().is_empty());
}
