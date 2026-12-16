use super::*;
#[cfg(unix)]
use serde_json::json;
use tokio::io::AsyncBufReadExt;

#[cfg(unix)]
#[tokio::test]
async fn test_ipc_server_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("test.sock");

    // 1. Create IpcServer
    let server = IpcServer::bind(&socket_path).await.unwrap();
    assert!(socket_path.exists());

    // Verify socket permissions are 0600
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(&socket_path).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "Socket permissions should be 0600");
    }

    // 2. Connect a client
    let client_stream = ipc::connect(&socket_path).await.unwrap();
    let mut conn = server.accept().await.unwrap();

    let (mut client_reader, mut client_write) = ipc::split_stream(client_stream);

    // 3. Client sends a request, server receives it
    let request = json!({
        "jsonrpc": "2.0",
        "method": "initialize",
        "params": {"cwd": "/tmp"},
        "id": 1
    });
    let mut request_bytes = serde_json::to_vec(&request).unwrap();
    request_bytes.push(b'\n');
    client_write.write_all(&request_bytes).await.unwrap();
    client_write.flush().await.unwrap();

    let msg = conn.recv_message().await.unwrap();
    match &msg {
        JsonRpcMessage::Request(req) => {
            assert_eq!(req.method, "initialize");
            assert_eq!(req.id, RequestId::Number(1));
            assert_eq!(req.params["cwd"], "/tmp");
        }
        _ => panic!("Expected Request, got {:?}", msg),
    }

    // 4. Server sends a response, client receives it
    conn.send_response(RequestId::Number(1), json!({"capabilities": {}}))
        .await
        .unwrap();

    let mut response_line = String::new();
    client_reader.read_line(&mut response_line).await.unwrap();
    let response_msg: JsonRpcMessage = serde_json::from_str(response_line.trim()).unwrap();
    match &response_msg {
        JsonRpcMessage::Response(resp) => {
            assert_eq!(resp.id, RequestId::Number(1));
            assert_eq!(resp.result, json!({"capabilities": {}}));
        }
        _ => panic!("Expected Response, got {:?}", response_msg),
    }

    // 5. Server sends a notification, client receives it
    conn.send_notification(
        "stream/event",
        json!({"type": "assistant_chunk", "content": "Hello"}),
    )
    .await
    .unwrap();

    let mut notif_line = String::new();
    client_reader.read_line(&mut notif_line).await.unwrap();
    let notif_msg: JsonRpcMessage = serde_json::from_str(notif_line.trim()).unwrap();
    match &notif_msg {
        JsonRpcMessage::Notification(notif) => {
            assert_eq!(notif.method, "stream/event");
            assert_eq!(notif.params["type"], "assistant_chunk");
            assert_eq!(notif.params["content"], "Hello");
        }
        _ => panic!("Expected Notification, got {:?}", notif_msg),
    }
}

#[tokio::test]
async fn test_ipc_connection_closed() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("closed.sock");

    let server = IpcServer::bind(&socket_path).await.unwrap();
    let client_stream = ipc::connect(&socket_path).await.unwrap();
    let mut conn = server.accept().await.unwrap();

    // Drop the client to close the connection
    drop(client_stream);

    let result = conn.recv_message().await;
    assert!(matches!(result, Err(IpcError::ConnectionClosed)));
}

#[tokio::test]
async fn test_ipc_send_error_response() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("error.sock");

    let server = IpcServer::bind(&socket_path).await.unwrap();
    let client_stream = ipc::connect(&socket_path).await.unwrap();
    let mut conn = server.accept().await.unwrap();

    let (mut client_reader, _client_write) = ipc::split_stream(client_stream);

    conn.send_error(
        Some(RequestId::Number(5)),
        JSONRPC_METHOD_NOT_FOUND,
        "Method not found".into(),
    )
    .await
    .unwrap();

    let mut line = String::new();
    client_reader.read_line(&mut line).await.unwrap();
    let msg: JsonRpcMessage = serde_json::from_str(line.trim()).unwrap();
    match &msg {
        JsonRpcMessage::ErrorResponse(err) => {
            assert_eq!(err.error.code, JSONRPC_METHOD_NOT_FOUND);
            assert_eq!(err.error.message, "Method not found");
            assert_eq!(err.id, Some(RequestId::Number(5)));
        }
        _ => panic!("Expected ErrorResponse, got {:?}", msg),
    }
}

#[tokio::test]
async fn test_ipc_server_socket_path() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("path.sock");

    let server = IpcServer::bind(&socket_path).await.unwrap();
    assert_eq!(server.socket_path(), socket_path);
}

#[cfg(unix)]
#[tokio::test]
async fn test_ipc_server_drop_cleans_up_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("drop.sock");

    {
        let _server = IpcServer::bind(&socket_path).await.unwrap();
        assert!(socket_path.exists());
    }
    // After drop, socket file should be removed
    assert!(!socket_path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn test_ipc_server_does_not_delete_live_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("live.sock");
    let server = IpcServer::bind(&socket_path).await.unwrap();

    let result = IpcServer::bind(&socket_path).await;
    assert!(matches!(
        result,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
    ));
    assert!(socket_path.exists());

    drop(server);
}

#[tokio::test]
async fn test_ipc_send_notification_refuses_oversized_frame() {
    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("oversized.sock");
    let server = IpcServer::bind(&socket_path).await.unwrap();
    let client_stream = ipc::connect(&socket_path).await.unwrap();
    let mut conn = server.accept().await.unwrap();
    let (mut client_reader, _client_write) = ipc::split_stream(client_stream);

    let oversized = serde_json::json!({ "data": "x".repeat(MAX_NDJSON_LINE_BYTES) });
    let error = conn
        .send_notification("stream/event", oversized)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

    // The refusal must not corrupt the write half: a normal frame follows.

    // A normal frame on the same connection still works after the refusal.
    conn.send_notification("stream/event", serde_json::json!({ "ok": true }))
        .await
        .unwrap();
    let mut line = String::new();
    client_reader.read_line(&mut line).await.unwrap();
    let msg: JsonRpcMessage = serde_json::from_str(line.trim()).unwrap();
    assert!(matches!(msg, JsonRpcMessage::Notification(_)));
}
