//! #1437: IPC project surfaces (`projectsStatus`, `projectsSwitch`,
//! `projectsRemove`, `projectsUpdateDesc`) all fail closed on ambiguity with
//! candidate ids and never silently pick another project.

use super::{
    scm_projects_remove, scm_projects_status, scm_projects_switch, scm_projects_update_desc,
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
    let sock_path = dir.join("resolver-test-ipc.sock");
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

fn reply_outcome(reply: JsonRpcMessage, id: i64) -> Result<String, String> {
    match reply {
        JsonRpcMessage::Response(resp) => {
            assert_eq!(resp.id, RequestId::Number(id));
            Ok(resp.result["project"]["cwd"]
                .as_str()
                .expect("project cwd in reply")
                .to_string())
        }
        JsonRpcMessage::ErrorResponse(err) => {
            assert_eq!(err.id, Some(RequestId::Number(id)));
            assert_eq!(err.error.code, JSONRPC_PROJECT_ERROR);
            Err(err.error.message)
        }
        other => panic!("unexpected reply: {other:?}"),
    }
}

async fn dummy_session(
    shared: &crate::SharedState,
    dir: &Path,
) -> (
    Arc<SharedSession>,
    u64,
    tokio::task::JoinHandle<()>,
    String,
    PathBuf,
) {
    let session_id = "resolver-test-session".to_string();
    let dir_buf = dir.to_path_buf();
    let sid = session_id.clone();
    let (session, _, _, _) = shared
        .session_registry
        .get_or_create_with_restore(
            &session_id,
            || {
                crate::build_shared_engine(
                    shared,
                    dir_buf.clone(),
                    sid.clone(),
                    "test".to_string(),
                    Default::default(),
                )
            },
            None,
        )
        .await;
    let (client_id, _rx) = session.add_client().await;
    (
        session,
        client_id,
        tokio::spawn(async {}),
        session_id,
        dir.to_path_buf(),
    )
}

#[tokio::test]
async fn ipc_project_surfaces_share_one_resolver_and_error_on_ambiguity() {
    let dir = TempDir::new().unwrap();
    let project_file = dir.path().join("projects.json");
    let mut cwds = Vec::new();
    let mut seed = Vec::new();
    for (i, (id, desc, accessed)) in [
        ("abcd0001", "Alpha Core", "2026-01-02T00:00:00Z"),
        ("abcd0002", "Beta Core", "2026-01-01T00:00:00Z"),
        ("zzzz0003", "Gamma Service", "2026-01-03T00:00:00Z"),
    ]
    .into_iter()
    .enumerate()
    {
        let cwd = dir.path().join(format!("ws-{i}"));
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd = cwd.to_string_lossy().into_owned();
        cwds.push(cwd.clone());
        seed.push(serde_json::json!({
            "id": id,
            "cwd": cwd,
            "description": desc,
            "created_at": "2026-01-01T00:00:00Z",
            "last_accessed": accessed,
        }));
    }
    std::fs::write(&project_file, serde_json::json!(seed).to_string()).unwrap();
    let shared =
        crate::startup::shared_state_for_test(dir.path(), KervanConfig::default(), None).await;
    let (mut client, writer) = loopback_ipc(dir.path()).await;

    // Valid queries: status and switch agree with the shared resolver.
    for (n, query) in ["abcd0001", "zzzz", "1", "Gamma", "ws-0"]
        .into_iter()
        .enumerate()
    {
        let id = (n * 3 + 1) as i64;
        let expected = shared
            .project_registry
            .find_project(query)
            .await
            .unwrap()
            .cwd;

        scm_projects_status(&shared, &writer, RequestId::Number(id), query.to_string()).await;
        assert_eq!(
            reply_outcome(recv(&mut client).await, id).unwrap(),
            expected
        );

        let (mut session, mut client_id, mut broadcast, mut session_id, mut work_cwd) =
            dummy_session(&shared, dir.path()).await;
        scm_projects_switch(
            &shared,
            &writer,
            &mut session,
            &mut client_id,
            &mut broadcast,
            &mut session_id,
            &mut work_cwd,
            RequestId::Number(id + 1),
            query.to_string(),
        )
        .await;
        assert_eq!(
            reply_outcome(recv(&mut client).await, id + 1).unwrap(),
            expected
        );
    }

    // Ambiguity and not-found: all three IPC handlers fail closed with the
    // candidate ids, never falling through to another matching stage.
    for (n, query) in ["abcd", "Core", "missing-project"].into_iter().enumerate() {
        let id = (100 + n * 3) as i64;
        let err = shared
            .project_registry
            .find_project(query)
            .await
            .unwrap_err();
        let is_ambiguous = err.contains("Ambiguous");

        scm_projects_status(&shared, &writer, RequestId::Number(id), query.to_string()).await;
        scm_projects_remove(
            &shared,
            &writer,
            RequestId::Number(id + 1),
            query.to_string(),
        )
        .await;
        let (mut session, mut client_id, mut broadcast, mut session_id, mut work_cwd) =
            dummy_session(&shared, dir.path()).await;
        scm_projects_switch(
            &shared,
            &writer,
            &mut session,
            &mut client_id,
            &mut broadcast,
            &mut session_id,
            &mut work_cwd,
            RequestId::Number(id + 2),
            query.to_string(),
        )
        .await;
        scm_projects_update_desc(
            &shared,
            &writer,
            RequestId::Number(id + 3),
            query.to_string(),
            "mutated".to_string(),
        )
        .await;

        for reply_id in [id, id + 1, id + 2, id + 3] {
            let got = reply_outcome(recv(&mut client).await, reply_id).unwrap_err();
            if is_ambiguous {
                assert!(got.contains("Ambiguous"), "{query}: {got}");
                assert!(
                    got.contains("abcd0001") && got.contains("abcd0002"),
                    "{got}"
                );
            } else {
                assert!(got.contains("No registered project"), "{query}: {got}");
            }
        }
    }
}
