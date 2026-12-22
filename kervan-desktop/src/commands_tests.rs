use super::*;

use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::server::IpcConnection;
use serde_json::json;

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

#[test]
fn connection_key_defaults_to_the_singleton_slot() {
    assert_eq!(connection_key(None), "");
    assert_eq!(connection_key(Some("chat:/work".to_owned())), "chat:/work");
    assert_eq!(connection_key(Some(String::new())), "");
}

/// Fake daemon accepting two bridge connections; each replies to one
/// request with its accept order so routing mistakes are visible.
async fn fake_daemon(socket: &std::path::Path) -> tokio::task::JoinHandle<()> {
    let listener = kervan_core::platform::ipc::bind(socket).expect("bind fake daemon socket");
    tokio::spawn(async move {
        for order in 1..=2u64 {
            let stream = kervan_core::platform::ipc::accept(&listener)
                .await
                .expect("accept bridge");
            tokio::spawn(async move {
                let mut conn = IpcConnection::from_stream(stream);
                if let Ok(JsonRpcMessage::Request(request)) = conn.recv_message().await {
                    let _ = conn.send_response(request.id, json!({"conn": order})).await;
                }
            });
        }
    })
}

async fn connect_bridge(socket: &std::path::Path) -> (DaemonBridge, mpsc::Receiver<Value>) {
    let (frames_tx, frames_rx) = mpsc::channel::<Value>(8);
    let bridge = DaemonBridge::connect(socket, None, frames_tx)
        .await
        .expect("connect bridge");
    (bridge, frames_rx)
}

/// Two named connections coexist: a frame sent on the second bridge is
/// answered by the second daemon connection only, and closing one slot
/// leaves the other untouched. Hermetic: tempdir socket, fake daemon.
#[tokio::test(flavor = "multi_thread")]
async fn bridge_state_routes_per_connection_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = unique_socket_path(&dir);
    let server = fake_daemon(&socket).await;

    let state = BridgeState::default();
    let (bridge_a, mut frames_a) = connect_bridge(&socket).await;
    let (bridge_b, mut frames_b) = connect_bridge(&socket).await;
    assert!(state.replace("chat:a", bridge_a).is_none());
    assert!(state.replace("chat:b", bridge_b).is_none());
    assert!(!state.is_empty());

    let bridge_b = state.current_key("chat:b").expect("slot b present");
    bridge_b
        .send_frame(json!({"id": 9, "method": "ping", "params": {}}))
        .await
        .expect("send on slot b");

    let response = tokio::time::timeout(std::time::Duration::from_secs(5), frames_b.recv())
        .await
        .expect("slot b response within timeout")
        .expect("slot b response present");
    assert_eq!(response.get("result"), Some(&json!({"conn": 2})));
    assert!(
        frames_a.try_recv().is_err(),
        "slot a must not receive slot b's response"
    );

    let taken = state.take_key("chat:a").expect("slot a present");
    taken.close();
    assert!(state.current_key("chat:a").is_none());
    assert!(
        state.current_key("chat:b").is_some(),
        "closing slot a must keep slot b"
    );
    assert!(!state.is_empty());

    state.take_key("chat:b").expect("slot b present").close();
    assert!(state.is_empty());
    assert!(state.take_key("missing").is_none());
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_state_replace_returns_the_displaced_bridge() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = unique_socket_path(&dir);
    let listener = kervan_core::platform::ipc::bind(&socket).expect("bind fake daemon socket");
    let server = tokio::spawn(async move {
        loop {
            let Ok(stream) = kervan_core::platform::ipc::accept(&listener).await else {
                break;
            };
            tokio::spawn(async move {
                let mut conn = IpcConnection::from_stream(stream);
                while conn.recv_message().await.is_ok() {}
            });
        }
    });

    let state = BridgeState::default();
    let (first, _rx_first) = connect_bridge(&socket).await;
    assert!(state.replace("chat:a", first).is_none());
    let (second, _rx_second) = connect_bridge(&socket).await;
    let displaced = state
        .replace("chat:a", second)
        .expect("second connect displaces the first bridge");
    assert!(displaced.status().connected);
    displaced.close();
    assert!(!displaced.status().connected);
    assert!(state.current_key("chat:a").is_some());

    state.take_key("chat:a").expect("slot present").close();
    server.abort();
}
