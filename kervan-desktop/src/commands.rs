//! Tauri command surface (#1240). Exactly these five commands are
//! allowlisted in `build.rs`; capabilities grant only their
//! `allow-daemon-*` / `allow-pick-attachments` permissions, so the webview
//! can reach the daemon bridge and the native picker — and nothing else.
//! In particular the dialog plugin's own commands stay ungranted: the
//! picker is opened Rust-side (`DialogExt`), never from JS.
//!
//! The state lock is only ever held to swap/clone the bridge handle — never
//! across an await.

use std::sync::Mutex;

use serde_json::Value;
use tauri::ipc::Channel;
use tauri_plugin_dialog::DialogExt;
use tokio::sync::mpsc;

use crate::attachment::{AttachmentKind, PickedAttachment};
use crate::bridge::{DaemonBridge, DaemonStatus};
use crate::tray;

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
            tray::apply_status(&app, &DaemonStatus::default());
            return Err(error);
        }
    };
    let status = bridge.status();
    state.store(bridge);
    tray::apply_status(&app, &status);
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
    tray::apply_status(&app, &DaemonStatus::default());
    Ok(())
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

/// Last known connection snapshot; `connected: false` before any connect.
#[tauri::command]
pub fn daemon_status(state: tauri::State<'_, BridgeState>) -> DaemonStatus {
    state
        .current()
        .map_or_else(DaemonStatus::default, |bridge| bridge.status())
}
