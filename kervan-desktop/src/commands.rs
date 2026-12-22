//! Tauri command surface (#1240). Exactly these four commands are
//! allowlisted in `build.rs`; capabilities grant only their
//! `allow-daemon-*` permissions, so the webview can reach the daemon
//! bridge and nothing else.
//!
//! Each webview connection that passes a `connection_id` gets its own
//! daemon bridge (its own UDS session, mirroring one browser tab's
//! WebSocket), so chat tabs never share — or replace — each other's
//! session. Callers that pass no id land on the default slot.
//!
//! The state lock is only ever held to swap/clone a bridge handle — never
//! across an await.

use std::collections::HashMap;
use crate::attachment::{AttachmentKind, PickedAttachment};
use tauri_plugin_dialog::DialogExt;
use std::sync::Mutex;

use serde_json::Value;
use tauri::ipc::Channel;
use tauri::Manager;
use tokio::sync::mpsc;

use crate::bridge::{DaemonBridge, DaemonStatus};

/// Slot for callers that pass no `connection_id` (the singleton transport).
const DEFAULT_CONNECTION_ID: &str = "";

fn connection_key(connection_id: Option<String>) -> String {
    connection_id.unwrap_or_else(|| DEFAULT_CONNECTION_ID.to_owned())
}

#[derive(Default)]
pub struct BridgeState {
    inner: Mutex<HashMap<String, DaemonBridge>>,
    /// Serializes connects: without it, two concurrent `daemon_connect`
    /// calls can each take/await/store and orphan the first bridge (and
    /// its frame-forwarder task) unreachable. A tokio mutex, held across
    /// the connect await — the std `inner` lock never is.
    connect_gate: tokio::sync::Mutex<()>,
}

impl BridgeState {
    /// Store `bridge` under `key`, returning the displaced bridge (if any)
    /// so the caller can close it outside the lock.
    fn replace(&self, key: &str, bridge: DaemonBridge) -> Option<DaemonBridge> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_owned(), bridge)
    }

    fn take_key(&self, key: &str) -> Option<DaemonBridge> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key)
    }

    fn current_key(&self, key: &str) -> Option<DaemonBridge> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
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
/// every inbound frame to the webview `Channel`. Reconnecting under the
/// same `connection_id` replaces only that connection's previous bridge;
/// other connections keep their own sessions.
#[tauri::command]
pub async fn daemon_connect(
    state: tauri::State<'_, BridgeState>,
    app: tauri::AppHandle,
    on_frame: Channel<Value>,
    connection_id: Option<String>,
) -> Result<DaemonStatus, String> {
    let key = connection_key(connection_id);
    let _connecting = state.connect_gate.lock().await;
    if let Some(previous) = state.take_key(&key) {
        previous.close();
    }
    let (frames_tx, mut frames_rx) = mpsc::channel::<Value>(64);
    let (bridge, _info) = match DaemonBridge::connect_discovered(frames_tx).await {
        Ok(pair) => pair,
        Err(error) => {
            if state.is_empty() {
                set_window_title(&app, "Kervan — daemon not found");
            }
            return Err(error);
        }
    };
    let status = bridge.status();
    if let Some(previous) = state.replace(&key, bridge) {
        previous.close();
    }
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
/// otherwise) on the connection named by `connection_id`. Responses arrive
/// on that connection's connect `Channel`.
#[tauri::command]
pub async fn daemon_send(
    state: tauri::State<'_, BridgeState>,
    frame: Value,
    connection_id: Option<String>,
) -> Result<(), String> {
    let key = connection_key(connection_id);
    let bridge = state.current_key(&key).ok_or_else(|| {
        "Cannot send because the desktop shell is not connected to a daemon. To fix, call daemon_connect first."
            .to_string()
    })?;
    bridge.send_frame(frame).await
}

/// Close one daemon connection (the default slot when no id is given).
#[tauri::command]
pub async fn daemon_close(
    state: tauri::State<'_, BridgeState>,
    app: tauri::AppHandle,
    connection_id: Option<String>,
) -> Result<(), String> {
    let key = connection_key(connection_id);
    if let Some(bridge) = state.take_key(&key) {
        bridge.close();
    }
    if state.is_empty() {
        set_window_title(&app, "Kervan — daemon disconnected");
    }
    Ok(())
}

/// Last known connection snapshot; `connected: false` before any connect.
#[tauri::command]
pub fn daemon_status(
    state: tauri::State<'_, BridgeState>,
    connection_id: Option<String>,
) -> DaemonStatus {
    let key = connection_key(connection_id);
    state
        .current_key(&key)
        .map_or_else(DaemonStatus::default, |bridge| bridge.status())
}

/// Open the native OS file picker for attachments (#1240 Wave 6) and return
/// the picked files as base64 payloads. Rust-side only: the dialog plugin's
/// JS commands hold no capability, and no `fs` permission exists — the
/// webview receives exactly the files the user picked here, already read
/// under the hard cap in `attachment.rs`. Cancelling the dialog is an
/// empty vec, not an error.
#[tauri::command]
pub async fn pick_attachments(
    app: tauri::AppHandle,
    kind: String,
) -> Result<Vec<PickedAttachment>, String> {
    let kind = AttachmentKind::parse(&kind)?;
    let (filter_name, extensions) = kind.dialog_filter();
    let picked = app
        .dialog()
        .file()
        .set_title("Attach files")
        .add_filter(filter_name, extensions)
        .blocking_pick_files();
    let Some(picked) = picked else {
        return Ok(Vec::new());
    };
    let mut paths = Vec::with_capacity(picked.len());
    for picked_path in picked {
        let path = picked_path.into_path().map_err(|e| {
            format!(
                "Cannot attach because a picked path is not a local file: {e}. To fix, pick the file again."
            )
        })?;
        paths.push(path);
    }
    crate::attachment::read_picked_attachments(&paths).await
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
