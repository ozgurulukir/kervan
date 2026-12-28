//! Handler-level regression (#1435): IPC project mutations must return a
//! JSON-RPC error when the registry cannot be persisted, never a success
//! reply. Uses the hermetic `SharedState` fixture and a loopback IPC pair.

use super::{
    scm_projects_new, scm_projects_remove, scm_projects_switch, scm_projects_update_desc,
    JSONRPC_PROJECT_ERROR,
};
use kervan_core::config::KervanConfig;
use kervan_core::engine::shared_session::SharedSession;
use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::{IpcConnection, IpcServer, IpcWriter};
use kervan_core::platform::ipc;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::sync::Mutex as TokioMutex;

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

fn assert_persist_error(reply: JsonRpcMessage, number: i64) {
    match reply {
        JsonRpcMessage::ErrorResponse(err) => {
            assert_eq!(err.id, Some(RequestId::Number(number)));
            assert_eq!(err.error.code, JSONRPC_PROJECT_ERROR);
            assert!(
                err.error.message.contains("persist registry"),
                "expected a persistence error, got: {}",
                err.error.message
            );
        }
        other => panic!("expected JSON-RPC error, got {other:?}"),
    }
}

/// Put a directory at the rename destination so writes fail deterministically
/// even when tests run as root.
fn make_unwritable(dir: &Path) {
    let file = dir.join("projects.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
}

async fn fixture() -> (
    TempDir,
    crate::SharedState,
    IpcConnection,
    Arc<TokioMutex<IpcWriter>>,
) {
    let dir = TempDir::new().unwrap();
    let shared =
        crate::startup::shared_state_for_test(dir.path(), KervanConfig::default(), None).await;
    let (client, writer) = loopback_ipc(dir.path()).await;
    (dir, shared, client, writer)
}

fn dummy_session(
    shared: &crate::SharedState,
    dir: &Path,
) -> (
    Arc<SharedSession>,
    u64,
    tokio::task::JoinHandle<()>,
    String,
    PathBuf,
) {
    let engine = crate::build_shared_engine(
        shared,
        dir.to_path_buf(),
        "test-session".to_string(),
        "test".to_string(),
        Default::default(),
    );
    (
        Arc::new(SharedSession::new(engine, 16)),
        1,
        tokio::spawn(async {}),
        "test-session".to_string(),
        dir.to_path_buf(),
    )
}

#[tokio::test]
async fn projects_update_desc_and_remove_report_persist_errors() {
    let (dir, shared, mut client, writer) = fixture().await;
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let entry = shared
        .project_registry
        .register(workspace.to_string_lossy().to_string(), "A".to_string())
        .await
        .unwrap();

    make_unwritable(dir.path());

    scm_projects_update_desc(
        &shared,
        &writer,
        RequestId::Number(1),
        entry.id.clone(),
        "Changed".to_string(),
    )
    .await;
    assert_persist_error(recv_message(&mut client).await, 1);

    scm_projects_remove(&shared, &writer, RequestId::Number(2), entry.id.clone()).await;
    assert_persist_error(recv_message(&mut client).await, 2);

    let entries = shared.project_registry.list().await;
    assert_eq!(entries.len(), 1, "failed IPC mutations leave memory intact");
    assert_eq!(entries[0].description, "A");
}

#[tokio::test]
async fn projects_new_and_switch_report_persist_errors() {
    let (dir, shared, mut client, writer) = fixture().await;
    let workspace = dir.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let target = dir.path().join("new-workspace");
    std::fs::create_dir_all(&target).unwrap();
    let entry = shared
        .project_registry
        .register(workspace.to_string_lossy().to_string(), "A".to_string())
        .await
        .unwrap();

    make_unwritable(dir.path());

    let (mut session, mut client_id, mut broadcast_handle, mut session_id, mut work_cwd) =
        dummy_session(&shared, dir.path());

    scm_projects_new(
        &shared,
        &writer,
        &mut session,
        &mut client_id,
        &mut broadcast_handle,
        &mut session_id,
        &mut work_cwd,
        RequestId::Number(3),
        target.to_string_lossy().to_string(),
        Some("New".to_string()),
    )
    .await;
    assert_persist_error(recv_message(&mut client).await, 3);

    scm_projects_switch(
        &shared,
        &writer,
        &mut session,
        &mut client_id,
        &mut broadcast_handle,
        &mut session_id,
        &mut work_cwd,
        RequestId::Number(4),
        entry.id.clone(),
    )
    .await;
    assert_persist_error(recv_message(&mut client).await, 4);
    assert_eq!(session_id, "test-session", "a failed touch does not switch");
    assert_eq!(work_cwd, dir.path());
    assert_eq!(shared.project_registry.list().await.len(), 1);
    assert!(tmp_files(dir.path()).is_empty());
}

fn tmp_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains(".tmp."))
        })
        .collect();
    files.sort();
    files
}
