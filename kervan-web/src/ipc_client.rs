//! Async JSON-RPC client over the daemon's UDS / named-pipe transport.
//!
//! One connection has a dedicated reader task (events + id-correlated replies)
//! and a dedicated writer task, so a streaming turn never blocks a request.
//! Both tasks are aborted on drop, which closes the transport — no explicit
//! disconnect is needed or possible in an async Rust `Drop`.
//!
//! `interprocess` is reused through `kervan_core::platform::ipc`, the daemon's
//! own transport seam; the wire format is `kervan_core::ipc::protocol`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kervan_core::ipc::protocol::IPC_PROTOCOL_VERSION;
use kervan_core::ipc::router::ClientMethod;
use kervan_core::ipc::server::IpcConnection;
use kervan_core::platform::ipc;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub use crate::control_channel::ControlChannel;

/// Client-side failures, including the daemon's structured JSON-RPC error.
#[derive(Debug, thiserror::Error)]
pub enum IpcClientError {
    #[error("IPC transport: {0}")]
    Transport(#[from] std::io::Error),
    #[error("IPC protocol: {0}")]
    Protocol(String),
    #[error("RPC error {code}: {message}")]
    Rpc {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    #[error("IPC request timed out after {0:?}")]
    Timeout(Duration),
    #[error("IPC connection closed")]
    Closed,
    #[error("IPC JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// A daemon notification (e.g. `stream/event`) handed to event subscribers.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub method: String,
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InitParams {
    pub cwd: PathBuf,
    pub shared_session_id: Option<String>,
    pub settings: Value,
    pub protocol_version: Option<String>,
}

impl InitParams {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            shared_session_id: None,
            settings: Value::Object(serde_json::Map::new()),
            protocol_version: Some(IPC_PROTOCOL_VERSION.to_owned()),
        }
    }
}

pub(crate) type Pending = HashMap<i64, oneshot::Sender<Result<Value, IpcClientError>>>;

pub(crate) struct Outgoing {
    pub(crate) id: i64,
    pub(crate) method: String,
    pub(crate) params: Value,
}

/// A connected client. Requests and events share the transport but not tasks.
pub struct IpcClient {
    outgoing: mpsc::UnboundedSender<Outgoing>,
    pending: Arc<Mutex<Pending>>,
    next_id: AtomicI64,
    events_rx: Option<mpsc::UnboundedReceiver<Notification>>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

impl IpcClient {
    /// Connect to a daemon socket (POSIX path / Windows named-pipe endpoint).
    pub async fn connect(socket: &Path) -> Result<Self, IpcClientError> {
        let stream = ipc::connect(socket).await?;
        let (reader, writer_arc) = IpcConnection::from_stream(stream).into_split();
        // The client keeps no clone, so unwrapping the sole owner cannot fail.
        // Unwrapping the mutex gives the writer task sole, lock-free ownership.
        let writer = Arc::try_unwrap(writer_arc)
            .map_err(|_| IpcClientError::Protocol("writer arc was shared".to_owned()))?
            .into_inner();

        let (out_tx, out_rx) = mpsc::unbounded_channel::<Outgoing>();
        let (event_tx, event_rx) = mpsc::unbounded_channel::<Notification>();
        let pending = Arc::new(Mutex::new(Pending::new()));
        let (reader, writer) =
            crate::ipc_tasks::spawn(reader, writer, Arc::clone(&pending), event_tx, out_rx);

        Ok(Self {
            outgoing: out_tx,
            pending,
            next_id: AtomicI64::new(1),
            events_rx: Some(event_rx),
            reader,
            writer,
        })
    }

    /// Send a raw JSON-RPC request and await its id-correlated reply. A zero
    /// timeout waits without a deadline (the daemon may be mid-turn).
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, IpcClientError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.outgoing
            .send(Outgoing {
                id,
                method: method.to_owned(),
                params,
            })
            .map_err(|_| IpcClientError::Closed)?;

        let received = if timeout.is_zero() {
            rx.await.ok()
        } else {
            tokio::time::timeout(timeout, rx)
                .await
                .ok()
                .and_then(|result| result.ok())
        };
        match received {
            Some(result) => result,
            None => {
                self.pending.lock().unwrap().remove(&id);
                Err(IpcClientError::Timeout(timeout))
            }
        }
    }

    /// Send a typed `ClientMethod`; its serde tag supplies method and params.
    pub async fn call(
        &self,
        method: ClientMethod,
        timeout: Duration,
    ) -> Result<Value, IpcClientError> {
        let value = serde_json::to_value(&method)?;
        let object = value.as_object().ok_or_else(|| {
            IpcClientError::Protocol("method did not serialize to an object".into())
        })?;
        let name = object
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| IpcClientError::Protocol("method has no 'method' tag".into()))?
            .to_owned();
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        self.request(&name, params, timeout).await
    }

    /// Perform the mandatory `initialize` handshake.
    pub async fn initialize(
        &self,
        params: &InitParams,
        timeout: Duration,
    ) -> Result<Value, IpcClientError> {
        self.call(
            ClientMethod::Initialize {
                cwd: params.cwd.clone(),
                model: None,
                settings: params.settings.clone(),
                protocol_version: params.protocol_version.clone(),
                resume_session_id: None,
                shared_session_id: params.shared_session_id.clone(),
            },
            timeout,
        )
        .await
    }

    /// Take the single event receiver; notifications are buffered until then.
    pub fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<Notification>> {
        self.events_rx.take()
    }
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
    }
}

#[cfg(test)]
#[path = "ipc_client_tests.rs"]
mod tests;
