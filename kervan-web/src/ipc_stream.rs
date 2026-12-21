//! Concurrent JSON-RPC IPC session: a reader task owns the read half so
//! notifications flow while a `submitMessage` RPC is parked.

use kervan_core::ipc::protocol::{
    JsonRpcMessage, JsonRpcNotification, RequestId, JSONRPC_SESSION_BUSY,
};
use kervan_core::ipc::server::IpcConnection;
use kervan_core::platform::ipc as platform_ipc;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
#[derive(Clone, Debug, PartialEq)]
pub enum RpcError {
    Rpc {
        code: i32,
        message: String,
        data: Option<Value>,
    },
    Transport(String),
    Timeout,
    Closed,
}

impl RpcError {
    pub fn code(&self) -> Option<i32> {
        match self {
            Self::Rpc { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Rpc { message, .. } => message,
            Self::Transport(message) => message,
            Self::Timeout => "request timed out",
            Self::Closed => "connection closed",
        }
    }

    pub fn data(&self) -> Option<&Value> {
        match self {
            Self::Rpc { data, .. } => data.as_ref(),
            _ => None,
        }
    }

    pub fn is_busy_refusal(&self) -> bool {
        self.code() == Some(JSONRPC_SESSION_BUSY)
            || self.message().to_ascii_lowercase().contains("session busy")
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rpc { message, .. } => write!(f, "IPC RPC error: {message}"),
            Self::Transport(message) => write!(f, "IPC transport error: {message}"),
            Self::Timeout => f.write_str("IPC request timed out"),
            Self::Closed => f.write_str("IPC connection closed"),
        }
    }
}

impl std::error::Error for RpcError {}

#[derive(Debug)]
pub enum SessionEvent {
    Notification(JsonRpcNotification),
    Disconnected,
}

type PendingMap = Arc<Mutex<HashMap<RequestId, oneshot::Sender<Result<Value, RpcError>>>>>;

/// Synchronous notification hook, invoked on the reader task in wire order so
/// notifications before an RPC response are routed before the response wakes
/// its waiter.
pub type NotificationHandler = Arc<dyn Fn(JsonRpcNotification) + Send + Sync>;

fn fail_pending(pending: &PendingMap, error: RpcError) {
    let senders: Vec<_> = {
        let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, sender)| sender).collect()
    };
    for sender in senders {
        let _ = sender.send(Err(error.clone()));
    }
}

/// Cloneable request handle shared by the connection loop and action tasks.
#[derive(Clone)]
pub struct IpcHandle {
    writer: mpsc::UnboundedSender<WriteCmd>,
    pending: PendingMap,
    next_id: Arc<AtomicI64>,
}

enum WriteCmd {
    Request {
        method: String,
        params: Value,
        id: RequestId,
    },
}

impl IpcHandle {
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, RpcError> {
        let id = RequestId::Number(self.next_id.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = oneshot::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(id.clone(), sender);
        }
        let command = WriteCmd::Request {
            method: method.to_owned(),
            params,
            id: id.clone(),
        };
        if self.writer.send(command).is_err() {
            self.forget(&id);
            return Err(RpcError::Closed);
        }
        let outcome = match timeout {
            Some(duration) => match tokio::time::timeout(duration, receiver).await {
                Ok(outcome) => outcome,
                Err(_) => {
                    self.forget(&id);
                    return Err(RpcError::Timeout);
                }
            },
            None => receiver.await,
        };
        match outcome {
            Ok(result) => result,
            Err(_) => Err(RpcError::Closed),
        }
    }

    fn forget(&self, id: &RequestId) {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(id);
    }
}

/// One daemon connection with a background reader and serialized writer.
pub struct IpcSession {
    handle: IpcHandle,
    events: Option<mpsc::UnboundedReceiver<SessionEvent>>,
    reader_abort: AbortHandle,
    writer_abort: AbortHandle,
}

impl IpcSession {
    /// Connect to a daemon socket, applying the platform filesystem-probe rule.
    pub async fn connect(socket_path: &Path) -> Result<Self, RpcError> {
        Self::connect_with_handler(socket_path, None).await
    }

    /// Connect with an optional synchronous notification hook. With a hook,
    /// notifications never enter the event channel; ordering against responses
    /// is preserved on the reader task.
    pub async fn connect_with_handler(
        socket_path: &Path,
        handler: Option<NotificationHandler>,
    ) -> Result<Self, RpcError> {
        let probe_supported = kervan_core::platform::paths::socket_fs_probe_supported();
        if probe_supported && !socket_path.exists() {
            return Err(RpcError::Transport(format!(
                "Daemon socket not found at {}",
                socket_path.display()
            )));
        }
        let stream = platform_ipc::connect(socket_path).await.map_err(|error| {
            RpcError::Transport(format!(
                "Failed to connect to {}: {error}",
                platform_ipc::endpoint_display(socket_path)
            ))
        })?;
        let (mut reader, writer) = IpcConnection::from_stream(stream).into_split();
        let mut writer = match Arc::try_unwrap(writer) {
            Ok(writer) => writer.into_inner(),
            Err(_) => unreachable!("exclusive writer half"),
        };
        let (commands_tx, mut commands_rx) = mpsc::unbounded_channel::<WriteCmd>();
        let (events_tx, events_rx) = mpsc::unbounded_channel::<SessionEvent>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));

        let writer_pending = Arc::clone(&pending);
        let writer_events = events_tx.clone();
        let writer_task = tokio::spawn(async move {
            while let Some(WriteCmd::Request { method, params, id }) = commands_rx.recv().await {
                if writer.send_request(&method, params, id).await.is_err() {
                    fail_pending(&writer_pending, RpcError::Closed);
                    let _ = writer_events.send(SessionEvent::Disconnected);
                    return;
                }
            }
        });

        let reader_pending = Arc::clone(&pending);
        let reader_task = tokio::spawn(async move {
            loop {
                match reader.recv_message().await {
                    Ok(JsonRpcMessage::Response(response)) => {
                        let sender = {
                            let mut guard =
                                reader_pending.lock().unwrap_or_else(|e| e.into_inner());
                            guard.remove(&response.id)
                        };
                        if let Some(sender) = sender {
                            let _ = sender.send(Ok(response.result));
                        }
                    }
                    Ok(JsonRpcMessage::ErrorResponse(error)) => {
                        if let Some(id) = error.id.clone() {
                            let sender = {
                                let mut guard =
                                    reader_pending.lock().unwrap_or_else(|e| e.into_inner());
                                guard.remove(&id)
                            };
                            if let Some(sender) = sender {
                                let data = error.error.data.clone();
                                let rpc_error = RpcError::Rpc {
                                    code: error.error.code,
                                    message: error.error.message,
                                    data,
                                };
                                let _ = sender.send(Err(rpc_error));
                            }
                        }
                    }
                    Ok(JsonRpcMessage::Notification(notification)) => match &handler {
                        Some(handler) => handler(notification),
                        None => {
                            if events_tx
                                .send(SessionEvent::Notification(notification))
                                .is_err()
                            {
                                break;
                            }
                        }
                    },
                    Ok(JsonRpcMessage::Request(_)) => {}
                    Err(_) => break,
                }
            }
            fail_pending(&reader_pending, RpcError::Closed);
            let _ = events_tx.send(SessionEvent::Disconnected);
        });

        let handle = IpcHandle {
            writer: commands_tx,
            pending,
            next_id: Arc::new(AtomicI64::new(1)),
        };
        Ok(Self {
            handle,
            events: Some(events_rx),
            reader_abort: reader_task.abort_handle(),
            writer_abort: writer_task.abort_handle(),
        })
    }

    pub fn handle(&self) -> IpcHandle {
        self.handle.clone()
    }

    pub fn take_events(&mut self) -> mpsc::UnboundedReceiver<SessionEvent> {
        self.events.take().expect("events receiver taken once")
    }

    pub fn close(&self) {
        self.reader_abort.abort();
        self.writer_abort.abort();
        fail_pending(&self.handle.pending, RpcError::Closed);
    }
}

impl Drop for IpcSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
#[path = "ipc_stream_tests.rs"]
mod tests;
