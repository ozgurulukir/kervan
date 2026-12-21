//! Tauri command surface (#1240). Exactly these four commands are
//! allowlisted in `build.rs`; capabilities grant only their
//! `allow-daemon-*` permissions, so the webview can reach the daemon
//! bridge and nothing else.
//!
//! The state lock is only ever held to swap/clone the bridge handle — never
//! across an await.

use std::sync::Mutex;

use serde_json::Value;
use tauri::ipc::Channel;
use tauri::Manager;
use tokio::sync::mpsc;

use crate::bridge::{DaemonBridge, DaemonStatus};

#[derive(Default)]
pub struct BridgeState {
    inner: Mutex<Option<DaemonBridge>>,
    /// Serializes connects: without it, two concurrent `daemon_connect`
    /// calls can each take/await/store and orphan the first bridge (and
    /// its frame-forwarder task) unreachable. A tokio mutex, held across
    /// the connect await — the std `inner` lock never is.
    connect_gate: tokio::sync::Mutex<()>,
}

impl BridgeState {
    fn take(&self) -> Option<DaemonBridge> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn store(&self, bridge: DaemonBridge) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(bridge);
    }

    fn current(&self) -> Option<DaemonBridge> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn set_window_title(app: &tauri::AppHandle, title: &str) {
    if let Some(window) = app.get_webview_window("main") {
        if let Err(error) = window.set_title(title) {
            tracing::warn!("cannot set desktop window title: {error}");
        }
    }
}

/// Discover the newest live daemon, connect over UDS/named pipe, and stream
/// every inbound frame to the webview `Channel`. Reconnecting replaces any
/// previous bridge.
#[tauri::command]
pub async fn daemon_connect(
    state: tauri::State<'_, BridgeState>,
    app: tauri::AppHandle,
    on_frame: Channel<Value>,
) -> Result<DaemonStatus, String> {
    let _connecting = state.connect_gate.lock().await;
    if let Some(previous) = state.take() {
        previous.close();
    }
    let (frames_tx, mut frames_rx) = mpsc::channel::<Value>(64);
    let (bridge, _info) = match DaemonBridge::connect_discovered(frames_tx).await {
        Ok(pair) => pair,
        Err(error) => {
            set_window_title(&app, "Kervan — daemon not found");
            return Err(error);
        }
    };
    let status = bridge.status();
    state.store(bridge);
    set_window_title(&app, "Kervan — daemon connected");
    tokio::spawn(async move {
        while let Some(frame) = frames_rx.recv().await {
            if on_frame.send(frame).is_err() {
                break;
            }
        }
    });
    Ok(status)
}

/// Send one JSON-RPC frame (request when it carries an `id`, notification
/// otherwise). Responses arrive on the connect `Channel`.
#[tauri::command]
pub async fn daemon_send(state: tauri::State<'_, BridgeState>, frame: Value) -> Result<(), String> {
    let bridge = state.current().ok_or_else(|| {
        "Cannot send because the desktop shell is not connected to a daemon. To fix, call daemon_connect first."
            .to_string()
    })?;
    bridge.send_frame(frame).await
}

/// Close the current daemon connection, if any.
#[tauri::command]
pub async fn daemon_close(
    state: tauri::State<'_, BridgeState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    if let Some(bridge) = state.take() {
        bridge.close();
    }
    set_window_title(&app, "Kervan — daemon disconnected");
    Ok(())
}

/// Last known connection snapshot; `connected: false` before any connect.
#[tauri::command]
pub fn daemon_status(state: tauri::State<'_, BridgeState>) -> DaemonStatus {
    state
        .current()
        .map_or_else(DaemonStatus::default, |bridge| bridge.status())
}
