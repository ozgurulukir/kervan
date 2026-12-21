//! Async UDS / named-pipe JSON-RPC client ported from the `kervan-ipc`
//! `IpcClient` surface. Transport is the `interprocess` + `tokio` stack already
//! owned by `kervan-core::platform::ipc` (single source of truth); this module
//! adds correlation, a control-channel event queue and typed `ClientMethod`
//! requests. No lock guard is held across an await.

use std::collections::VecDeque;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use kervan_core::ipc::protocol::{JsonRpcMessage, JsonRpcNotification, RequestId};
use kervan_core::ipc::router::ClientMethod;
use kervan_core::ipc::server::IpcConnection;
use serde_json::Value;

pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum IpcClientError {
    Connect(String),
    Io(std::io::Error),
    Json(serde_json::Error),
    Rpc {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    Timeout,
    Closed,
    BadMethod,
}

impl fmt::Display for IpcClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(m) => write!(f, "IPC connect failed: {m}"),
            Self::Io(e) => write!(f, "IPC I/O error: {e}"),
            Self::Json(e) => write!(f, "IPC JSON error: {e}"),
            Self::Rpc { message, .. } => write!(f, "IPC RPC error: {message}"),
            Self::Timeout => write!(f, "IPC request timed out"),
            Self::Closed => write!(f, "IPC connection closed"),
            Self::BadMethod => write!(f, "IPC method cannot be serialized"),
        }
    }
}

impl std::error::Error for IpcClientError {}

impl From<std::io::Error> for IpcClientError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for IpcClientError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<kervan_core::ipc::server::IpcError> for IpcClientError {
    fn from(value: kervan_core::ipc::server::IpcError) -> Self {
        use kervan_core::ipc::server::IpcError;
        match value {
            IpcError::Io(error) => Self::Io(error),
            IpcError::Json(error) => Self::Json(error),
            IpcError::ConnectionClosed => Self::Closed,
            IpcError::FrameTooLarge => Self::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "IPC frame too large",
            )),
        }
    }
}

/// Extract the wire method name and params from a typed `ClientMethod`
/// (`#[serde(tag = "method", content = "params")]`).
fn split_method(method: &ClientMethod) -> Result<(String, Value), IpcClientError> {
    match serde_json::to_value(method)? {
        Value::Object(obj) => {
            let name = obj
                .get("method")
                .and_then(Value::as_str)
                .ok_or(IpcClientError::BadMethod)?
                .to_owned();
            let params = obj.get("params").cloned().unwrap_or(Value::Null);
            Ok((name, params))
        }
        _ => Err(IpcClientError::BadMethod),
    }
}

/// One connection to the daemon. Dropping it closes the transport; the
/// control-channel events collected so far are dropped with it.
pub struct IpcClient {
    conn: IpcConnection,
    next_id: i64,
    events: VecDeque<JsonRpcNotification>,
}

impl IpcClient {
    /// Connect to a daemon socket, honouring the platform filesystem-probe
    /// rule (named pipes cannot be stat'ed, so Windows dials directly).
    pub async fn connect(socket_path: &Path) -> Result<Self, IpcClientError> {
        use kervan_core::platform::{ipc, paths};
        if paths::socket_fs_probe_supported() && !socket_path.exists() {
            return Err(IpcClientError::Connect(format!(
                "Daemon socket not found at {}",
                socket_path.display()
            )));
        }
        let stream = ipc::connect(socket_path).await.map_err(|e| {
            IpcClientError::Connect(format!(
                "Failed to connect to {}: {e}",
                ipc::endpoint_display(socket_path)
            ))
        })?;
        Ok(Self {
            conn: IpcConnection::from_stream(stream),
            next_id: 1,
            events: VecDeque::new(),
        })
    }

    /// Drain notifications received while awaiting responses (the control
    /// channel: permission asks, turn events, broadcasts).
    pub fn take_events(&mut self) -> Vec<JsonRpcNotification> {
        self.events.drain(..).collect()
    }

    /// Send a request by name and correlate its response by id. Notifications
    /// arriving meanwhile are queued for [`Self::take_events`].
    pub async fn raw_request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, IpcClientError> {
        let id = RequestId::Number(self.next_id);
        self.next_id += 1;
        self.conn.send_request(method, params, id.clone()).await?;
        tokio::time::timeout(timeout, self.read_response(&id))
            .await
            .map_err(|_| IpcClientError::Timeout)?
    }

    async fn read_response(&mut self, id: &RequestId) -> Result<Value, IpcClientError> {
        loop {
            match self.conn.recv_message().await? {
                JsonRpcMessage::Response(resp) if &resp.id == id => return Ok(resp.result),
                JsonRpcMessage::ErrorResponse(err) if err.id.as_ref() == Some(id) => {
                    return Err(IpcClientError::Rpc {
                        code: err.error.code,
                        message: err.error.message,
                        data: err.error.data,
                    });
                }
                JsonRpcMessage::Notification(notification) => self.events.push_back(notification),
                // Server-initiated requests and responses to other ids belong
                // to other correlation slots; never let them answer this one.
                _ => {}
            }
        }
    }

    /// Send a typed `ClientMethod` and return its result value.
    pub async fn request(
        &mut self,
        method: ClientMethod,
        timeout: Duration,
    ) -> Result<Value, IpcClientError> {
        let (name, params) = split_method(&method)?;
        self.raw_request(&name, params, timeout).await
    }

    /// Explicit close; equivalent to dropping the client.
    pub fn disconnect(self) {
        drop(self);
    }
}

#[cfg(test)]
#[path = "ipc_tests.rs"]
mod tests;
