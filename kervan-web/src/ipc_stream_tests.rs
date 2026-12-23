//! Hermetic IPC stream tests: notifications arrive while a request is parked.

use super::{IpcSession, SessionEvent};
use kervan_core::ipc::protocol::{JsonRpcMessage, JsonRpcNotification};
use kervan_core::ipc::server::IpcConnection;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn notifications_stream_while_a_request_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-stream-notifications.sock");
    let listener = kervan_core::platform::ipc::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let stream = kervan_core::platform::ipc::accept(&listener).await.unwrap();
        let mut conn = IpcConnection::from_stream(stream);
        while let Ok(JsonRpcMessage::Request(request)) = conn.recv_message().await {
            if request.method == "submitMessage" {
                conn.send_notification(
                    "stream/event",
                    json!({ "type": "assistant_chunk", "client_id": 7 }),
                )
                .await
                .unwrap();
                conn.send_notification("stream/event", json!({ "type": "result", "client_id": 7 }))
                    .await
                    .unwrap();
            }
            conn.send_response(request.id, json!({ "ok": true }))
                .await
                .unwrap();
        }
    });
    let mut session = IpcSession::connect(&socket).await.unwrap();
    let handle = session.handle();
    let mut events = session.take_events();
    let request = tokio::spawn(async move {
        handle
            .request("submitMessage", json!({ "prompt": "hi" }), None)
            .await
    });
    let mut seen = Vec::new();
    while seen.len() < 2 {
        match events.recv().await.unwrap() {
            SessionEvent::Notification(JsonRpcNotification { method, params, .. }) => {
                seen.push((method, params["type"].as_str().unwrap().to_owned()));
            }
            SessionEvent::Disconnected => panic!("daemon disconnected early"),
        }
    }
    assert_eq!(
        seen,
        [
            ("stream/event".to_owned(), "assistant_chunk".to_owned()),
            ("stream/event".to_owned(), "result".to_owned()),
        ]
    );
    let result = tokio::time::timeout(Duration::from_secs(2), request)
        .await
        .expect("request resolves")
        .unwrap()
        .unwrap();
    assert_eq!(result["ok"], true);
    session.close();
    server.abort();
}

#[tokio::test]
async fn timed_out_request_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan-web-stream-timeout.sock");
    let listener = kervan_core::platform::ipc::bind(&socket).unwrap();
    let server = tokio::spawn(async move {
        let stream = kervan_core::platform::ipc::accept(&listener).await.unwrap();
        let mut conn = IpcConnection::from_stream(stream);
        let _ = conn.recv_message().await;
        std::future::pending::<()>().await;
    });
    let session = IpcSession::connect(&socket).await.unwrap();
    let error = session
        .handle()
        .request("neverAnswers", json!({}), Some(Duration::from_millis(50)))
        .await
        .unwrap_err();
    assert!(matches!(error, super::RpcError::Timeout));
    session.close();
    server.abort();
}
