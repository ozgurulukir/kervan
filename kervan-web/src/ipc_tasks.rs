//! Reader/writer tasks behind [`super::ipc_client::IpcClient`].
//!
//! Splitting them out keeps the client's public API file inside the repository
//! length budget. Neither task holds a lock across an await: the writer owns
//! its `IpcWriter` outright, and the shared pending map is touched in short
//! critical sections before or after each await.

use std::sync::{Arc, Mutex};

use kervan_core::ipc::protocol::{JsonRpcMessage, RequestId};
use kervan_core::ipc::server::{IpcReader, IpcWriter};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::ipc_client::{IpcClientError, Notification, Outgoing, Pending};

/// Start the two tasks. Replies and notifications are dispatched by the
/// reader; requests are serialized by the writer.
pub(crate) fn spawn(
    mut reader: IpcReader,
    mut writer: IpcWriter,
    pending: Arc<Mutex<Pending>>,
    event_tx: mpsc::UnboundedSender<Notification>,
    mut out_rx: mpsc::UnboundedReceiver<Outgoing>,
) -> (JoinHandle<()>, JoinHandle<()>) {
    let reader_pending = Arc::clone(&pending);
    let reader = tokio::spawn(async move {
        loop {
            match reader.recv_message().await {
                Ok(JsonRpcMessage::Response(response)) => {
                    if let RequestId::Number(id) = response.id {
                        if let Some(tx) = reader_pending.lock().unwrap().remove(&id) {
                            let _ = tx.send(Ok(response.result));
                        }
                    }
                }
                Ok(JsonRpcMessage::ErrorResponse(error)) => {
                    if let Some(RequestId::Number(id)) = error.id {
                        let failure = IpcClientError::Rpc {
                            code: error.error.code,
                            message: error.error.message,
                            data: error.error.data,
                        };
                        if let Some(tx) = reader_pending.lock().unwrap().remove(&id) {
                            let _ = tx.send(Err(failure));
                        }
                    }
                }
                Ok(JsonRpcMessage::Notification(notification)) => {
                    let _ = event_tx.send(Notification {
                        method: notification.method,
                        params: notification.params,
                    });
                }
                // The daemon never sends method calls to a client.
                Ok(JsonRpcMessage::Request(_)) => {}
                Err(_) => break,
            }
        }
        for (_, tx) in reader_pending.lock().unwrap().drain() {
            let _ = tx.send(Err(IpcClientError::Closed));
        }
    });

    let writer_pending = Arc::clone(&pending);
    let writer = tokio::spawn(async move {
        while let Some(out) = out_rx.recv().await {
            let request = writer
                .send_request(&out.method, out.params, RequestId::Number(out.id))
                .await;
            if let Err(error) = request {
                if let Some(tx) = writer_pending.lock().unwrap().remove(&out.id) {
                    let _ = tx.send(Err(IpcClientError::Transport(error)));
                }
                break;
            }
        }
    });

    (reader, writer)
}
