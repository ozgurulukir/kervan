//! Direct daemon IPC bridge (#1240): discovery reuses
//! `kervan_web::discovery`, transport reuses `kervan_core::platform::ipc`
//! (UDS on unix, named pipe on Windows) — no localhost HTTP/WebSocket hop.
//!
//! One reader task owns the inbound half and forwards every JSON-RPC message
//! (responses, notifications, server requests) as a `serde_json::Value` into
//! an mpsc channel; outbound frames go through the shared writer. No lock
//! guard is held across an await: the writer sits behind a tokio mutex (its
//! send is the await), and the status behind a std mutex that is only ever
//! taken for a clone-and-release.

use std::path::Path;
use std::sync::{Arc, Mutex};

use kervan_core::ipc::server::{IpcConnection, IpcWriter};
use kervan_web::discovery::{discover_daemons, select_newest, DaemonInfo};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;

/// Inbound daemon frames, in wire order, for the Tauri `Channel` forwarder.
pub type FrameSink = mpsc::Sender<Value>;

/// Snapshot returned to the webview by `daemon_status` / `daemon_connect`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct DaemonStatus {
    pub connected: bool,
    pub socket: Option<String>,
    pub pid: Option<i64>,
    pub session_id: Option<String>,
    pub started_at: Option<String>,
}

impl DaemonStatus {
    fn from_info(info: &DaemonInfo) -> Self {
        Self {
            connected: true,
            socket: Some(info.socket.clone()),
            pid: Some(info.pid),
            session_id: Some(info.session_id.clone()),
            started_at: Some(info.started_at.clone()),
        }
    }
}

pub use crate::frame::{classify_frame, OutboundFrame};

/// Newest live daemon from the shared discovery seam (fixed socket first,
/// legacy meta-directory scan as fallback — same roots as `kervan-web`).
pub fn discover() -> Option<DaemonInfo> {
    let legacy = kervan_core::platform::paths::socket_dir();
    let daemons = discover_daemons(Some(&legacy));
    select_newest(&daemons).cloned()
}

struct BridgeInner {
    writer: Arc<tokio::sync::Mutex<IpcWriter>>,
    status: Arc<Mutex<DaemonStatus>>,
    reader_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// One live daemon connection. Cheap to clone (all state behind `Arc`), so
/// command handlers can clone it out of the state lock and drop the guard
/// before awaiting a send.
#[derive(Clone)]
pub struct DaemonBridge {
    inner: Arc<BridgeInner>,
}

impl DaemonBridge {
    /// Connect to an explicit daemon socket (hermetic test seam; production
    /// goes through [`Self::connect_discovered`]).
    pub async fn connect(
        socket: &Path,
        info: Option<DaemonInfo>,
        frames: FrameSink,
    ) -> Result<Self, String> {
        let stream = kervan_core::platform::ipc::connect(socket).await.map_err(|e| {
            format!(
                "Cannot connect to the Kervan daemon at {}: {e}. To fix, start the daemon, then retry.",
                kervan_core::platform::ipc::endpoint_display(socket)
            )
        })?;
        let (mut reader, writer) = IpcConnection::from_stream(stream).into_split();
        let status = Arc::new(Mutex::new(match &info {
            Some(info) => DaemonStatus::from_info(info),
            None => DaemonStatus {
                connected: true,
                socket: Some(socket.display().to_string()),
                ..DaemonStatus::default()
            },
        }));
        let reader_status = Arc::clone(&status);
        let reader_task = tokio::spawn(async move {
            while let Ok(message) = reader.recv_message().await {
                let value = serde_json::to_value(&message).unwrap_or(Value::Null);
                if frames.send(value).await.is_err() {
                    break;
                }
            }
            // The daemon went away (or we were closed): the next status poll
            // must not keep reporting a live peer.
            let mut status = reader_status.lock().unwrap_or_else(|e| e.into_inner());
            status.connected = false;
        });
        Ok(Self {
            inner: Arc::new(BridgeInner {
                writer,
                status,
                reader_task: Mutex::new(Some(reader_task)),
            }),
        })
    }

    /// Discover the newest live daemon and connect to it.
    pub async fn connect_discovered(frames: FrameSink) -> Result<(Self, DaemonInfo), String> {
        let info = discover().ok_or_else(|| {
            "Cannot connect because no live Kervan daemon was discovered. To fix, start `kervan-core`, then retry."
                .to_string()
        })?;
        let socket = std::path::PathBuf::from(&info.socket);
        let bridge = Self::connect(&socket, Some(info.clone()), frames).await?;
        Ok((bridge, info))
    }

    /// Send one webview frame; requests are answered through the frame
    /// channel like every other inbound message (same duplex shape as the
    /// WebSocket transport).
    pub async fn send_frame(&self, frame: Value) -> Result<(), String> {
        let mut writer = self.inner.writer.lock().await;
        match classify_frame(&frame)? {
            OutboundFrame::Request { method, params, id } => {
                writer.send_request(&method, params, id).await.map_err(|e| {
                    format!("Cannot send request because the daemon IPC write failed: {e}")
                })
            }
            OutboundFrame::Notification { method, params } => writer
                .send_notification(&method, params)
                .await
                .map_err(|e| {
                    format!("Cannot send notification because the daemon IPC write failed: {e}")
                }),
        }
    }

    /// Current connection snapshot (clone out of the lock, never held).
    pub fn status(&self) -> DaemonStatus {
        self.inner
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Stop the reader task; the writer half drops with the last clone.
    pub fn close(&self) {
        let task = self
            .inner
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(task) = task {
            task.abort();
        }
        let mut status = self.inner.status.lock().unwrap_or_else(|e| e.into_inner());
        status.connected = false;
    }
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
