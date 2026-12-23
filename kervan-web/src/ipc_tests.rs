//! Hermetic IPC tests: a throwaway local socket stands in for the daemon. The
//! client handshakes, collects streamed events, and closes on drop.

use std::path::PathBuf;
use std::time::Duration;

use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::router::ClientMethod;
use kervan_core::ipc::server::IpcConnection;
use serde_json::json;

use super::{IpcClient, IpcClientError};

fn initialize(shared_session_id: Option<&str>) -> ClientMethod {
    ClientMethod::Initialize {
        cwd: PathBuf::from("/w"),
        model: None,
        settings: json!({}),
        protocol_version: Some("1".into()),
        resume_session_id: None,
        shared_session_id: shared_session_id.map(str::to_owned),
    }
}

#[tokio::test]
async fn client_handshakes_streams_events_and_closes_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-ipc-handshake.sock");
    let listener = kervan_core::platform::ipc::bind(&socket).unwrap();

    let server = tokio::spawn(async move {
        let stream = kervan_core::platform::ipc::accept(&listener).await.unwrap();
        let mut conn = IpcConnection::from_stream(stream);
        let mut methods = Vec::new();

        let request = match conn.recv_message().await.unwrap() {
            JsonRpcMessage::Request(request) => request,
            other => panic!("expected initialize request, got {other:?}"),
        };
        methods.push(request.method.clone());
        assert_eq!(request.method, "initialize");
        assert_eq!(request.params["shared_session_id"], "home");
        conn.send_response(request.id, json!({ "session_id": "home", "model": "m" }))
            .await
            .unwrap();

        // Control-channel events arrive between responses.
        conn.send_notification("permission_request", json!({ "tool_use_id": "tu1" }))
            .await
            .unwrap();
        conn.send_notification("turnEvent", json!({ "text": "hi" }))
            .await
            .unwrap();

        let request = match conn.recv_message().await.unwrap() {
            JsonRpcMessage::Request(request) => request,
            other => panic!("expected trust.add request, got {other:?}"),
        };
        methods.push(request.method.clone());
        assert_eq!(request.method, "trust.add");
        assert_eq!(request.params["via"], "web");
        conn.send_response(request.id, json!({ "success": true }))
            .await
            .unwrap();

        // Once the client drops, the transport reports EOF.
        let eof = conn.recv_message().await.is_err();
        (methods, eof)
    });

    let mut client = IpcClient::connect(&socket).await.unwrap();
    let init = client
        .request(initialize(Some("home")), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(init["session_id"], "home");

    let result = client
        .request(
            ClientMethod::TrustAdd {
                path: "/repo".into(),
                scope: Some("full".into()),
                via: Some("web".into()),
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap();
    assert_eq!(result["success"], true);

    // Notifications sent between the two responses are read while awaiting
    // the next response and queued on the control channel.
    let events = client.take_events();
    assert_eq!(events.len(), 2, "notifications are queued, not dropped");
    assert_eq!(events[0].method, "permission_request");
    assert_eq!(events[1].method, "turnEvent");
    assert!(
        client.take_events().is_empty(),
        "take_events drains the queue"
    );

    drop(client);
    let (methods, eof) = server.await.unwrap();
    assert_eq!(methods, ["initialize", "trust.add"]);
    assert!(eof, "dropping the client cleans up the transport");
}

#[tokio::test]
async fn rpc_errors_keep_their_structured_data_for_the_trust_card() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-ipc-rpc-error.sock");
    let listener = kervan_core::platform::ipc::bind(&socket).unwrap();

    let server = tokio::spawn(async move {
        let stream = kervan_core::platform::ipc::accept(&listener).await.unwrap();
        let mut conn = IpcConnection::from_stream(stream);
        let request = match conn.recv_message().await.unwrap() {
            JsonRpcMessage::Request(request) => request,
            other => panic!("expected request, got {other:?}"),
        };
        conn.send_error_with_data(
            Some(request.id),
            -32003,
            "workspace trust gate: refusing".into(),
            json!({ "code": "workspace_untrusted", "canonical_path": "/repo" }),
        )
        .await
        .unwrap();
    });

    let mut client = IpcClient::connect(&socket).await.unwrap();
    let error = client
        .request(initialize(None), Duration::from_secs(2))
        .await
        .unwrap_err();
    match error {
        IpcClientError::Rpc {
            code,
            message,
            data,
        } => {
            assert_eq!(code, -32003);
            assert!(message.contains("workspace trust gate"));
            let error_object = json!({ "data": data });
            let card = crate::trust_card::is_workspace_untrusted_error(&error_object)
                .expect("structured data survives the client");
            assert_eq!(card.canonical_path.as_deref(), Some("/repo"));
        }
        other => panic!("expected Rpc error, got {other}"),
    }
    server.await.unwrap();
}

#[tokio::test]
async fn missing_socket_fails_to_connect() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("absent.sock");
    let error = match IpcClient::connect(&socket).await {
        Ok(_) => panic!("a missing socket must fail to connect"),
        Err(error) => error,
    };
    assert!(matches!(error, IpcClientError::Connect(_)));
    // Windows cannot stat a named pipe, so it dials and reports a different
    // message; only the error variant is portable across platforms.
    #[cfg(unix)]
    assert!(error.to_string().contains("not found"));
}
