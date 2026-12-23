//! Handler-level pins for `scm_mesh_pair`, `scm_mesh_status`, and
//! `scm_mesh_scan` (#1321, #1309 m2 follow-up).
//!
//! Uses a hermetic `SharedState` fixture anchored in a `TempDir` and a
//! real loopback `IpcServer`/`IpcConnection` pair (no live daemon, no
//! `~/.kervan` reads).

use super::{scm_mesh_pair, scm_mesh_scan, scm_mesh_status};
use kervan_core::config::{KervanConfig, MeshConfig};
use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::{IpcConnection, IpcServer, IpcWriter};
use kervan_core::mesh::{
    MeshDiscoveryManager, MeshStack, MeshTransportServer, NodeIdentity, PeerRegistry, WireScrubber,
};
use kervan_core::platform::ipc;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::{Mutex as TokioMutex, RwLock};

async fn loopback_ipc(dir: &Path) -> (IpcConnection, Arc<TokioMutex<IpcWriter>>) {
    let sock_path = dir.join("test-ipc.sock");
    let server = IpcServer::bind(&sock_path)
        .await
        .expect("bind loopback ipc");
    let (client_res, server_res) = tokio::join!(ipc::connect(&sock_path), server.accept());
    let client = IpcConnection::from_stream(client_res.expect("connect loopback ipc"));
    let (_, writer) = server_res.expect("accept loopback ipc").into_split();
    (client, writer)
}

async fn recv_message(client: &mut IpcConnection) -> JsonRpcMessage {
    tokio::time::timeout(std::time::Duration::from_secs(5), client.recv_message())
        .await
        .expect("timed out waiting for handler response")
        .expect("ipc recv error")
}

fn mesh_config(dir: &Path, enabled: bool, discovery_enabled: bool, mode: &str) -> KervanConfig {
    KervanConfig {
        mesh: MeshConfig {
            enabled,
            discovery_enabled,
            discovery_mode: mode.to_string(),
            state_dir: Some(dir.join("mesh").to_string_lossy().into_owned()),
            bind_addr: "127.0.0.1".to_string(),
            listen_port: 0,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[tokio::test]
async fn scm_mesh_pair_returns_error_when_mesh_server_is_none() {
    let dir = TempDir::new().unwrap();
    let cfg = mesh_config(dir.path(), false, false, "disabled");
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg, None).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    scm_mesh_pair(&shared, &writer, RequestId::Number(1), "127.0.0.1:1".into()).await;

    match recv_message(&mut client).await {
        JsonRpcMessage::ErrorResponse(err) => {
            assert_eq!(err.id, Some(RequestId::Number(1)));
            assert!(
                err.error.message.contains("mesh is disabled"),
                "unexpected error message: {}",
                err.error.message
            );
        }
        other => panic!("expected JSON-RPC error, got {other:?}"),
    }
}

#[tokio::test]
async fn scm_mesh_pair_records_outbound_quarantined_candidate_locally() {
    let dir = TempDir::new().unwrap();
    let dir_a = dir.path().join("a");
    let dir_b = dir.path().join("b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let id_a = NodeIdentity::load_or_create(dir_a.join("id.json"), Some("node-a".into())).unwrap();
    let reg_a = PeerRegistry::load_or_create(dir_a.join("peers.json")).unwrap();
    let id_b = NodeIdentity::load_or_create(dir_b.join("id.json"), Some("node-b".into())).unwrap();
    let reg_b = PeerRegistry::load_or_create(dir_b.join("peers.json")).unwrap();

    let srv_cfg = MeshConfig {
        bind_addr: "127.0.0.1".into(),
        listen_port: 0,
        ..Default::default()
    };
    let server_a = Arc::new(
        MeshTransportServer::start(id_a, reg_a, &srv_cfg, Arc::new(WireScrubber::default()))
            .await
            .expect("start server_a"),
    );
    let server_b = MeshTransportServer::start(
        id_b.clone(),
        reg_b,
        &srv_cfg,
        Arc::new(WireScrubber::default()),
    )
    .await
    .expect("start server_b");
    let endpoint_b = server_b.local_addr.to_string();

    let stack = Arc::new(MeshStack::for_test(
        Some(Arc::clone(&server_a)),
        None,
        None,
        None,
    ));
    let cfg = mesh_config(dir.path(), true, false, "disabled");
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg, Some(stack)).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    scm_mesh_pair(&shared, &writer, RequestId::Number(2), endpoint_b).await;

    match recv_message(&mut client).await {
        JsonRpcMessage::Response(resp) => {
            let result = resp.result;
            assert_eq!(result["status"], "pending_consent");
            assert_eq!(result["candidate_peer"]["node_id"], id_b.node_id);
        }
        other => panic!("expected pending_consent response, got {other:?}"),
    }

    let pending = server_a.list_pending().await;
    assert_eq!(
        pending.len(),
        1,
        "outbound candidate must be recorded locally"
    );
    assert_eq!(pending[0].candidate_peer.node_id, id_b.node_id);
}

#[tokio::test]
async fn scm_mesh_status_stopped_discovery_reports_false_and_omits_bind_addr() {
    let dir = TempDir::new().unwrap();
    let cfg = mesh_config(dir.path(), true, false, "disabled");
    let identity =
        NodeIdentity::load_or_create(dir.path().join("id.json"), Some("node-s".into())).unwrap();
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
    ));
    let disc = MeshDiscoveryManager::start(identity, cfg.mesh.clone(), reg, None)
        .await
        .expect("start stopped discovery");
    assert!(!disc.is_running());

    let stack = Arc::new(MeshStack::for_test(None, Some(disc), None, None));
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg, Some(stack)).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    scm_mesh_status(&shared, &writer, RequestId::Number(3)).await;

    match recv_message(&mut client).await {
        JsonRpcMessage::Response(resp) => {
            let v = resp.result;
            assert_eq!(v["enabled"], false);
            assert_eq!(v["server_running"], false);
            assert_eq!(v["discovery_enabled"], false);
            assert_eq!(v["discovery_running"], false);
            assert!(v.get("bind_addr").is_none(), "wire: {v}");
            assert!(v.get("listen_port").is_none(), "wire: {v}");
        }
        other => panic!("expected status response, got {other:?}"),
    }
}

#[tokio::test]
async fn scm_mesh_scan_stopped_discovery_returns_disabled() {
    let dir = TempDir::new().unwrap();
    let cfg = mesh_config(dir.path(), true, false, "disabled");
    let identity =
        NodeIdentity::load_or_create(dir.path().join("id.json"), Some("node-d".into())).unwrap();
    let reg = Arc::new(RwLock::new(
        PeerRegistry::load_or_create(dir.path().join("peers.json")).unwrap(),
    ));
    let disc = MeshDiscoveryManager::start(identity, cfg.mesh.clone(), reg, None)
        .await
        .expect("start stopped discovery");
    let stack = Arc::new(MeshStack::for_test(None, Some(disc), None, None));
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg, Some(stack)).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    scm_mesh_scan(&shared, &writer, RequestId::Number(4), Some(false), None).await;

    match recv_message(&mut client).await {
        JsonRpcMessage::Response(resp) => {
            assert_eq!(resp.result["discovery_state"], "disabled");
            assert_eq!(resp.result["mesh_enabled"], false);
        }
        other => panic!("expected scan response, got {other:?}"),
    }
}

#[tokio::test]
async fn scm_mesh_scan_enabled_without_discovery_handle_returns_unavailable() {
    let dir = TempDir::new().unwrap();
    let cfg = mesh_config(dir.path(), true, true, "passive");
    let shared = crate::startup::shared_state_for_test(dir.path(), cfg, None).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    scm_mesh_scan(&shared, &writer, RequestId::Number(5), Some(false), None).await;

    match recv_message(&mut client).await {
        JsonRpcMessage::Response(resp) => {
            assert_eq!(resp.result["discovery_state"], "unavailable");
            assert_eq!(resp.result["mesh_enabled"], false);
        }
        other => panic!("expected scan response, got {other:?}"),
    }
}
