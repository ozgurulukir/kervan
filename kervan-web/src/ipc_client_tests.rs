//! Hermetic IPC tests against a throwaway daemon on a tempdir socket.

use super::*;
use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::server::IpcConnection;
use kervan_core::platform::ipc::TransportStream;
use serde_json::json;

async fn handle_connection(stream: TransportStream) {
    let mut connection = IpcConnection::from_stream(stream);
    while let Ok(JsonRpcMessage::Request(request)) = connection.recv_message().await {
        let result = if request.method == "initialize" {
            json!({ "session_id": "s1", "config_path": "/tmp/config.json" })
        } else {
            json!({ "ok": true, "method": request.method })
        };
        connection.send_response(request.id, result).await.unwrap();
        if request.method == "initialize" {
            connection
                .send_notification("stream/event", json!({ "event": "ready" }))
                .await
                .unwrap();
        }
    }
}

async fn spawn_daemon(socket: &Path) -> JoinHandle<()> {
    let listener = ipc::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok(stream) = ipc::accept(&listener).await {
            tokio::spawn(handle_connection(stream));
        }
    })
}

fn init_params(cwd: &Path) -> InitParams {
    let mut params = InitParams::new(cwd);
    params.shared_session_id = Some("test-session".to_owned());
    params
}

#[tokio::test]
async fn client_initializes_streams_events_and_closes_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan.sock");
    let daemon = spawn_daemon(&socket).await;

    let mut client = IpcClient::connect(&socket).await.unwrap();
    let mut events = client.take_events().expect("one event receiver");
    let result = client
        .initialize(&init_params(dir.path()), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(result["session_id"], "s1");

    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.method, "stream/event");
    assert_eq!(event.params["event"], "ready");

    drop(client);
    daemon.abort();
}

#[tokio::test]
async fn typed_call_sends_the_serde_method_tag() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan.sock");
    let daemon = spawn_daemon(&socket).await;

    let client = IpcClient::connect(&socket).await.unwrap();
    client
        .initialize(&init_params(dir.path()), Duration::from_secs(2))
        .await
        .unwrap();
    let result = client
        .call(ClientMethod::TrustList, Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(result["method"], "trust.list");
    assert_eq!(result["ok"], true);
    daemon.abort();
}

#[tokio::test]
async fn control_channel_uses_its_own_connection_and_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("kervan.sock");
    let daemon = spawn_daemon(&socket).await;

    let client = IpcClient::connect(&socket).await.unwrap();
    client
        .initialize(&init_params(dir.path()), Duration::from_secs(2))
        .await
        .unwrap();

    let control =
        ControlChannel::attach(&socket, &init_params(dir.path()), Duration::from_secs(2)).await;
    let result = control
        .request("abort", json!({}), Duration::from_secs(2), &client)
        .await
        .unwrap();
    assert_eq!(result["method"], "abort");

    // A control connection that never comes up degrades to the main client.
    let missing = dir.path().join("absent.sock");
    let degraded = ControlChannel::attach(
        &missing,
        &init_params(dir.path()),
        Duration::from_millis(20),
    )
    .await;
    let result = degraded
        .request("abort", json!({}), Duration::from_secs(2), &client)
        .await
        .unwrap();
    assert_eq!(result["method"], "abort");
    daemon.abort();
}
