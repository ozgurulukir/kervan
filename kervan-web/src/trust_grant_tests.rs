//! Hermetic grant tests: a fake daemon records the handshake order and params.

use super::*;
use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::server::IpcConnection;
use kervan_core::platform::ipc;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn grant_handshakes_before_the_gated_write() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan.sock");
    let listener = ipc::bind(&socket).unwrap();
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);

    let daemon = tokio::spawn(async move {
        let stream = ipc::accept(&listener).await.unwrap();
        let mut connection = IpcConnection::from_stream(stream);
        for expected in ["initialize", "trust.add"] {
            match connection.recv_message().await.unwrap() {
                JsonRpcMessage::Request(request) => {
                    assert_eq!(request.method, expected, "handshake must precede the write");
                    recorded
                        .lock()
                        .unwrap()
                        .push((request.method, request.params));
                    connection
                        .send_response(request.id, json!({ "granted": true }))
                        .await
                        .unwrap();
                }
                _ => panic!("expected a request"),
            }
        }
        // The client drops after the grant; the connection closes here.
        assert!(connection.recv_message().await.is_err());
    });

    let result = grant_workspace_trust(&GrantWorkspaceTrustOptions {
        socket: &socket,
        path: "/srv/project",
        scope: TrustGrantScope::ReadOnly,
        cwd: dir.path(),
        timeout: Duration::from_secs(2),
    })
    .await
    .unwrap();
    assert_eq!(result["granted"], true);
    daemon.await.unwrap();

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "initialize");
    assert_eq!(calls[0].1["shared_session_id"], TRUST_GRANT_SESSION);
    assert_eq!(calls[1].0, "trust.add");
    assert_eq!(calls[1].1["path"], "/srv/project");
    assert_eq!(calls[1].1["scope"], "read-only");
    assert_eq!(calls[1].1["via"], "web");
}

#[tokio::test]
async fn a_refused_handshake_never_sends_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan.sock");
    let listener = ipc::bind(&socket).unwrap();
    let daemon = tokio::spawn(async move {
        let stream = ipc::accept(&listener).await.unwrap();
        let mut connection = IpcConnection::from_stream(stream);
        match connection.recv_message().await.unwrap() {
            JsonRpcMessage::Request(request) => {
                assert_eq!(request.method, "initialize");
                connection
                    .send_error(Some(request.id), -32000, "workspace_untrusted".to_owned())
                    .await
                    .unwrap();
            }
            _ => panic!("expected initialize"),
        }
        assert!(connection.recv_message().await.is_err());
    });

    let error = grant_workspace_trust(&GrantWorkspaceTrustOptions {
        socket: &socket,
        path: "/srv/project",
        scope: TrustGrantScope::Full,
        cwd: dir.path(),
        timeout: Duration::from_secs(2),
    })
    .await
    .unwrap_err();
    assert!(matches!(error, IpcClientError::Rpc { .. }), "{error:?}");
    daemon.await.unwrap();
}

#[test]
fn remediation_names_both_operator_steps() {
    let text = trust_grant_remediation("/srv/project");
    assert!(text.contains("kervan trust add '/srv/project'"), "{text}");
    assert!(text.contains("kervan config reload"), "{text}");
    assert_eq!(TrustGrantScope::Full.as_str(), "full");
    assert_eq!(TrustGrantScope::ReadOnly.as_str(), "read-only");
}
