//! #1437: IPC team-spawn surfaces (`teamSpawn`, `teamSpawnAndRun`) share the
//! project resolver and never fall through to a raw directory on ambiguity.

use super::*;
use kervan_core::config::KervanConfig;
use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::{IpcConnection, IpcServer, IpcWriter};
use kervan_core::platform::ipc;
use std::path::Path;
use tempfile::TempDir;
use tokio::sync::Mutex as TokioMutex;

async fn loopback_ipc(dir: &Path) -> (IpcConnection, Arc<TokioMutex<IpcWriter>>) {
    let sock_path = dir.join("team-spawn-resolver-test.sock");
    let server = IpcServer::bind(&sock_path).await.unwrap();
    let (client_res, server_res) = tokio::join!(ipc::connect(&sock_path), server.accept());
    let client = IpcConnection::from_stream(client_res.unwrap());
    let (_, writer) = server_res.unwrap().into_split();
    (client, writer)
}

async fn recv(client: &mut IpcConnection) -> JsonRpcMessage {
    loop {
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), client.recv_message())
            .await
            .expect("timed out waiting for reply")
            .expect("ipc recv error");
        if !matches!(msg, JsonRpcMessage::Notification(_)) {
            return msg;
        }
    }
}

fn error_message(reply: JsonRpcMessage, id: i64) -> String {
    match reply {
        JsonRpcMessage::ErrorResponse(err) => {
            assert_eq!(err.id, Some(RequestId::Number(id)));
            assert_eq!(err.error.code, JSONRPC_APP_ERROR);
            err.error.message
        }
        other => panic!("expected error reply for {id}, got {other:?}"),
    }
}

/// Two registry entries share an existing directory path in their
/// descriptions, so the query is simultaneously ambiguous and a real path.
async fn ambiguous_directory_fixture(dir: &Path) -> (crate::SharedState, String, Vec<String>) {
    let shared_dir = dir.join("shared-api");
    std::fs::create_dir_all(shared_dir.join(".kervan")).unwrap();
    let query = shared_dir.to_string_lossy().into_owned();
    let mut cwds = Vec::new();
    let mut seed = Vec::new();
    for (i, id) in ["aaaa0001", "bbbb0002"].into_iter().enumerate() {
        let cwd = dir.join(format!("ws-{i}"));
        std::fs::create_dir_all(cwd.join(".kervan")).unwrap();
        let cwd = cwd.to_string_lossy().into_owned();
        cwds.push(cwd.clone());
        seed.push(serde_json::json!({
            "id": id,
            "cwd": cwd,
            "description": format!("{} Shared API at {query}", if i == 0 { "Alpha" } else { "Beta" }),
            "created_at": "2026-01-01T00:00:00Z",
            "last_accessed": null,
        }));
    }
    std::fs::write(
        dir.join("projects.json"),
        serde_json::json!(seed).to_string(),
    )
    .unwrap();
    let shared = crate::startup::shared_state_for_test(dir, KervanConfig::default(), None).await;
    (shared, query, cwds)
}

#[tokio::test]
async fn team_spawn_surfaces_fail_closed_on_ambiguous_project_directory() {
    let dir = TempDir::new().unwrap();
    let (shared, query, cwds) = ambiguous_directory_fixture(dir.path()).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;
    let work_cwd = PathBuf::from(&cwds[0]);

    let registry_err = shared
        .project_registry
        .find_project(&query)
        .await
        .unwrap_err();
    assert!(
        registry_err.contains("Ambiguous")
            && registry_err.contains("aaaa0001")
            && registry_err.contains("bbbb0002"),
        "{registry_err}"
    );

    scm_team_spawn(
        &shared,
        &work_cwd,
        &writer,
        RequestId::Number(1),
        None,
        "parallel".to_string(),
        "noop".to_string(),
        None,
        Some(query.clone()),
    )
    .await;
    let spawn_err = error_message(recv(&mut client).await, 1);
    assert!(spawn_err.contains("Ambiguous"), "{spawn_err}");
    assert!(
        spawn_err.contains("aaaa0001") && spawn_err.contains("bbbb0002"),
        "{spawn_err}"
    );

    scm_team_spawn_and_run(
        &shared,
        &work_cwd,
        &writer,
        RequestId::Number(2),
        None,
        "parallel".to_string(),
        "noop".to_string(),
        None,
        false,
        None,
        Some(query.clone()),
    )
    .await;
    let run_err = error_message(recv(&mut client).await, 2);
    assert!(run_err.contains("Ambiguous"), "{run_err}");
    assert!(
        run_err.contains("aaaa0001") && run_err.contains("bbbb0002"),
        "{run_err}"
    );
}

#[tokio::test]
async fn resolve_spawn_project_agrees_with_shared_resolver() {
    let dir = TempDir::new().unwrap();
    let (shared, query, cwds) = ambiguous_directory_fixture(dir.path()).await;
    let unregistered = dir.path().join("unregistered");
    std::fs::create_dir_all(unregistered.join(".kervan")).unwrap();
    let work_cwd = PathBuf::from(&cwds[0]);

    for (valid, expected) in [
        ("aaaa0001", cwds[0].as_str()),
        ("bbbb", cwds[1].as_str()),
        ("Alpha", cwds[0].as_str()),
    ] {
        let expected_cwd = shared
            .project_registry
            .find_project(valid)
            .await
            .unwrap()
            .cwd;
        assert_eq!(expected_cwd, expected);
        let (cwd, store) = resolve_spawn_project(&shared, Some(valid), &work_cwd)
            .await
            .unwrap();
        assert_eq!(cwd.to_string_lossy(), expected_cwd);
        assert!(store.is_some());
    }

    // Legacy fallback still accepts an unregistered existing directory when
    // the shared resolver reports a plain not-found (not ambiguity).
    let unregistered_str = unregistered.to_string_lossy();
    assert!(shared
        .project_registry
        .find_project(&unregistered_str)
        .await
        .is_err());
    let (cwd, store) = resolve_spawn_project(&shared, Some(&unregistered_str), &work_cwd)
        .await
        .unwrap();
    assert_eq!(cwd, unregistered);
    assert!(store.is_some());

    let (cwd, store) = resolve_spawn_project(&shared, None, &work_cwd)
        .await
        .unwrap();
    assert_eq!(cwd, work_cwd);
    assert!(store.is_none());

    let err = resolve_spawn_project(&shared, Some(&query), &work_cwd)
        .await
        .err()
        .expect("ambiguous query must fail");
    assert!(err.contains("Ambiguous"), "{err}");
    assert!(
        err.contains("aaaa0001") && err.contains("bbbb0002"),
        "{err}"
    );
}
