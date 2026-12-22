use super::*;

use kervan_core::ipc::protocol::RequestId;
use serde_json::json;

#[test]
fn classify_frame_marks_id_frames_as_requests() {
    let frame = json!({"jsonrpc":"2.0","id":7,"method":"ping","params":{"a":1}});
    assert_eq!(
        classify_frame(&frame),
        Ok(OutboundFrame::Request {
            method: "ping".to_string(),
            params: json!({"a": 1}),
            id: RequestId::Number(7),
        })
    );
    let frame = json!({"id":"req-1","method":"ping"});
    assert_eq!(
        classify_frame(&frame),
        Ok(OutboundFrame::Request {
            method: "ping".to_string(),
            params: Value::Null,
            id: RequestId::String("req-1".to_string()),
        })
    );
}

#[test]
fn classify_frame_marks_id_less_frames_as_notifications() {
    let frame = json!({"method":"turn/event","params":[1, 2]});
    assert_eq!(
        classify_frame(&frame),
        Ok(OutboundFrame::Notification {
            method: "turn/event".to_string(),
            params: json!([1, 2]),
        })
    );
    let frame = json!({"id":null,"method":"turn/event"});
    assert!(matches!(
        classify_frame(&frame),
        Ok(OutboundFrame::Notification { .. })
    ));
}

#[test]
fn classify_frame_rejects_frames_without_a_string_method() {
    for frame in [
        json!({"params":{}}),
        json!({"method":42}),
        json!([1, 2, 3]),
        json!("ping"),
    ] {
        assert!(
            classify_frame(&frame).is_err(),
            "frame must be rejected: {frame}"
        );
    }
    let frame = json!({"id":1.5,"method":"ping"});
    assert!(
        classify_frame(&frame).is_err(),
        "non-integer numeric id must be rejected: {frame}"
    );
}

/// Unique socket path inside `dir`. On Windows the pipe name derives from
/// the file name alone (`\\.\pipe\kervan-<file_name>`), so a fixed name
/// collides across parallel tests (second bind: PermissionDenied); the
/// tempdir's random basename keeps each test's pipe distinct.
fn unique_socket_path(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let stem = dir
        .path()
        .file_name()
        .expect("tempdir has a file name")
        .to_string_lossy();
    dir.path().join(format!("kervan-{stem}.sock"))
}

/// Hermetic round-trip: a fake daemon on a tempdir socket answers one
/// request and pushes one notification; the bridge must surface both, in
/// order, on its frame channel. Never touches a real daemon or state root.
#[tokio::test(flavor = "multi_thread")]
async fn bridge_relays_request_responses_and_notifications() {
    use kervan_core::ipc::protocol::JsonRpcMessage;
    use kervan_core::ipc::server::IpcConnection;

    let dir = tempfile::tempdir().expect("tempdir");
    let socket = unique_socket_path(&dir);
    let listener = kervan_core::platform::ipc::bind(&socket).expect("bind fake daemon socket");
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        let stream = kervan_core::platform::ipc::accept(&listener)
            .await
            .expect("accept bridge");
        let mut conn = IpcConnection::from_stream(stream);
        let message = conn.recv_message().await.expect("read request");
        match message {
            JsonRpcMessage::Request(request) => {
                assert_eq!(request.method, "ping");
                assert_eq!(request.params, json!({"a": 1}));
                conn.send_response(request.id, json!({"pong": true}))
                    .await
                    .expect("send response");
            }
            other => panic!("expected a request, got {other:?}"),
        }
        conn.send_notification("turn/event", json!({"kind": "done"}))
            .await
            .expect("send notification");
        drop(server_socket);
    });

    let (frames_tx, mut frames_rx) = mpsc::channel::<Value>(8);
    let bridge = DaemonBridge::connect(&socket, None, frames_tx)
        .await
        .expect("connect bridge");
    assert!(bridge.status().connected);

    bridge
        .send_frame(json!({"jsonrpc":"2.0","id":3,"method":"ping","params":{"a":1}}))
        .await
        .expect("send request frame");

    let response = tokio::time::timeout(std::time::Duration::from_secs(5), frames_rx.recv())
        .await
        .expect("response frame within timeout")
        .expect("response frame present");
    assert_eq!(response.get("id"), Some(&json!(3)));
    assert_eq!(response.get("result"), Some(&json!({"pong": true})));

    let notification = tokio::time::timeout(std::time::Duration::from_secs(5), frames_rx.recv())
        .await
        .expect("notification frame within timeout")
        .expect("notification frame present");
    assert_eq!(notification.get("method"), Some(&json!("turn/event")));
    assert_eq!(notification.get("params"), Some(&json!({"kind": "done"})));

    bridge.close();
    assert!(!bridge.status().connected);
    server.await.expect("fake daemon task");
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_connect_reports_missing_socket() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("nope.sock");
    let (frames_tx, _frames_rx) = mpsc::channel::<Value>(1);
    let error = DaemonBridge::connect(&socket, None, frames_tx)
        .await
        .err()
        .expect("connect to a missing socket must fail");
    assert!(error.contains("Cannot connect"), "error was: {error}");
}
