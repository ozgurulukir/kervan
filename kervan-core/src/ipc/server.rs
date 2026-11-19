use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::frame::{read_bounded_line, MAX_NDJSON_LINE_BYTES};
use super::protocol::*;
use crate::platform::ipc::{
    self, BufReaderTransport, BufWriterTransport, TransportListener, TransportStream,
};

/// IPC error types
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Connection closed")]
    ConnectionClosed,
    #[error(
        "NDJSON frame exceeded the {}-byte limit; connection dropped",
        MAX_NDJSON_LINE_BYTES
    )]
    FrameTooLarge,
}

/// IPC server listening on a local socket (unix domain socket on unix,
/// named pipe on Windows — see [`crate::platform::ipc`]).
pub struct IpcServer {
    listener: TransportListener,
    socket_path: PathBuf,
    /// Counts refused connections so a refusal flood cannot turn into one
    /// blocking `eprintln!` per `accept()` iteration (there is no rate limit
    /// above this code).
    refused_connections: AtomicU64,
}

/// A single IPC connection with buffered read/write
pub struct IpcConnection {
    reader: BufReaderTransport,
    writer: BufWriterTransport,
}

/// The read half of a split connection — owned exclusively by whichever task
/// reads requests, so it never contends with event writers.
pub struct IpcReader {
    reader: BufReaderTransport,
}

/// The write half of a split connection, meant to live behind a shared mutex
/// and be used by request responses, turn-event streams and broadcasts alike.
pub struct IpcWriter {
    writer: BufWriterTransport,
}

impl IpcServer {
    /// Bind to a local socket at the given path.
    /// Sets socket file permissions to 0600 on unix (owner-only access).
    pub async fn bind(socket_path: &Path) -> std::io::Result<Self> {
        if socket_path.exists() {
            match ipc::connect(socket_path).await {
                Ok(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AddrInUse,
                        format!("IPC socket is already in use: {}", socket_path.display()),
                    ));
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionRefused
                            | std::io::ErrorKind::NotFound
                            | std::io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    // #457 finding 5: only unlink an entry that IS a socket
                    // owned by the current user — a name-squatted plain file
                    // or foreign-owned entry must fail startup loudly, not
                    // be silently deleted. The socket dir is owner-only in
                    // the default layout, so this fires only when the dir
                    // was redirected to a shared location.
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::{FileTypeExt, MetadataExt};
                        let meta = std::fs::symlink_metadata(socket_path)?;
                        let uid = unsafe { libc::getuid() };
                        if !meta.file_type().is_socket() || meta.uid() != uid {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                format!(
                                    "refusing to remove non-socket or foreign-owned entry at {}: delete it manually (#457)",
                                    socket_path.display()
                                ),
                            ));
                        }
                    }
                    std::fs::remove_file(socket_path)?;
                }
                Err(error) => return Err(error),
            }
        }

        let listener = ipc::bind(socket_path)?;

        // Set socket file permissions to 0600 (unix only; named pipes have
        // no socket file).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(socket_path, perms)?;
        }

        Ok(Self {
            listener,
            socket_path: socket_path.to_path_buf(),
            refused_connections: AtomicU64::new(0),
        })
    }

    /// Accept a new connection, wrapping it in BufReader/BufWriter.
    ///
    /// A peer whose identity cannot be established is refused and logged, and
    /// the accept loop keeps serving (#457 finding 1, second review). The socket
    /// directory is already `0700` and the socket `0600`, so the kernel is the
    /// real boundary; this check makes it explicit and auditable instead of
    /// implicit.
    ///
    /// Logging is bounded: the first few refusals and then every thousandth are
    /// reported, so a refusal flood costs a counter increment rather than a
    /// blocking write on the accept task per attempt.
    pub async fn accept(&self) -> std::io::Result<IpcConnection> {
        loop {
            let stream = ipc::accept(&self.listener).await?;
            let refusal = match ipc::peer_identity(&stream) {
                ipc::PeerIdentity::SameUser(_) | ipc::PeerIdentity::Unknown => None,
                ipc::PeerIdentity::DifferentUser {
                    daemon_euid,
                    peer_euid,
                } => Some(format!(
                    "uid {peer_euid} (daemon runs as uid {daemon_euid})"
                )),
                ipc::PeerIdentity::Unverifiable => {
                    Some("unverifiable peer credentials".to_string())
                }
            };
            if let Some(reason) = refusal {
                let seen = self.refused_connections.fetch_add(1, Ordering::Relaxed) + 1;
                if seen <= 5 || seen.is_multiple_of(1000) {
                    eprintln!("Refusing IPC connection from {reason}; {seen} refused so far");
                }
                // Dropping the stream closes it before any handshake.
                drop(stream);
                continue;
            }
            let (reader, writer) = ipc::split_stream(stream);
            return Ok(IpcConnection { reader, writer });
        }
    }

    /// Returns the socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

impl IpcConnection {
    /// Create an IpcConnection wrapping an existing transport stream.
    pub fn from_stream(stream: TransportStream) -> Self {
        let (reader, writer) = ipc::split_stream(stream);
        Self { reader, writer }
    }

    /// Split into an exclusively-owned reader and a shared, mutex-guarded
    /// writer: request reading then never blocks event writers (the reader
    /// parks while a turn streams, writers keep flowing).
    pub fn into_split(self) -> (IpcReader, Arc<tokio::sync::Mutex<IpcWriter>>) {
        let IpcConnection { reader, writer } = self;
        (
            IpcReader { reader },
            Arc::new(tokio::sync::Mutex::new(IpcWriter { writer })),
        )
    }

    /// Send a JSON-RPC request as NDJSON.
    pub async fn send_request(
        &mut self,
        method: &str,
        params: Value,
        id: RequestId,
    ) -> std::io::Result<()> {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params,
            id,
        };
        send_json(&mut self.writer, &request).await
    }

    /// Send a JSON-RPC success response as NDJSON.
    pub async fn send_response(&mut self, id: RequestId, result: Value) -> std::io::Result<()> {
        let response = JsonRpcResponse::success(id, result);
        send_json(&mut self.writer, &response).await
    }

    /// Send a JSON-RPC error response as NDJSON.
    pub async fn send_error(
        &mut self,
        id: Option<RequestId>,
        code: i32,
        message: String,
    ) -> std::io::Result<()> {
        let error_response = JsonRpcErrorResponse::new(id, code, message);
        send_json(&mut self.writer, &error_response).await
    }

    /// Send a JSON-RPC error response with structured `data` as NDJSON.
    /// Same wire shape as [`Self::send_error`] plus the error-object `data`
    /// member (e.g. the per-connection trust gate's `workspace_untrusted`
    /// verdict fields).
    pub async fn send_error_with_data(
        &mut self,
        id: Option<RequestId>,
        code: i32,
        message: String,
        data: Value,
    ) -> std::io::Result<()> {
        let error_response = JsonRpcErrorResponse::with_data(id, code, message, data);
        send_json(&mut self.writer, &error_response).await
    }

    /// Send a JSON-RPC notification as NDJSON.
    pub async fn send_notification(&mut self, method: &str, params: Value) -> std::io::Result<()> {
        let notification = JsonRpcNotification::new(method, params);
        send_json(&mut self.writer, &notification).await
    }

    /// Read one NDJSON line and parse it as a JsonRpcMessage.
    ///
    /// The line is read through the bounded reader ([`MAX_NDJSON_LINE_BYTES`]
    /// cap); a peer streaming an unterminated frame past the cap fails with
    /// [`IpcError::FrameTooLarge`] instead of growing the heap.
    pub async fn recv_message(&mut self) -> Result<JsonRpcMessage, IpcError> {
        let line = read_bounded_line(&mut self.reader, MAX_NDJSON_LINE_BYTES).await?;
        let message = decode_ndjson_line(&line)?;
        Ok(message)
    }
}

impl IpcReader {
    /// Read one NDJSON line and parse it as a JsonRpcMessage.
    ///
    /// Same bounded-frame semantics as [`IpcConnection::recv_message`].
    pub async fn recv_message(&mut self) -> Result<JsonRpcMessage, IpcError> {
        let line = read_bounded_line(&mut self.reader, MAX_NDJSON_LINE_BYTES).await?;
        let message = decode_ndjson_line(&line)?;
        Ok(message)
    }
}

impl IpcWriter {
    /// Send a JSON-RPC request as NDJSON.
    pub async fn send_request(
        &mut self,
        method: &str,
        params: Value,
        id: RequestId,
    ) -> std::io::Result<()> {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params,
            id,
        };
        send_json(&mut self.writer, &request).await
    }

    /// Send a JSON-RPC success response as NDJSON.
    pub async fn send_response(&mut self, id: RequestId, result: Value) -> std::io::Result<()> {
        let response = JsonRpcResponse::success(id, result);
        send_json(&mut self.writer, &response).await
    }

    /// Send a JSON-RPC error response as NDJSON.
    pub async fn send_error(
        &mut self,
        id: Option<RequestId>,
        code: i32,
        message: String,
    ) -> std::io::Result<()> {
        let error_response = JsonRpcErrorResponse::new(id, code, message);
        send_json(&mut self.writer, &error_response).await
    }

    /// Send a JSON-RPC error response with structured `data` as NDJSON.
    /// See [`IpcConnection::send_error_with_data`].
    pub async fn send_error_with_data(
        &mut self,
        id: Option<RequestId>,
        code: i32,
        message: String,
        data: Value,
    ) -> std::io::Result<()> {
        let error_response = JsonRpcErrorResponse::with_data(id, code, message, data);
        send_json(&mut self.writer, &error_response).await
    }

    /// Send a JSON-RPC notification as NDJSON.
    pub async fn send_notification(&mut self, method: &str, params: Value) -> std::io::Result<()> {
        let notification = JsonRpcNotification::new(method, params);
        send_json(&mut self.writer, &notification).await
    }
}

/// Encode a JSON-RPC frame and write it as one NDJSON line.
async fn send_json<T: serde::Serialize>(
    writer: &mut BufWriterTransport,
    value: &T,
) -> std::io::Result<()> {
    let bytes = encode_ndjson(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use serde_json::json;
    use tokio::io::AsyncBufReadExt;

    #[cfg(unix)]
    #[tokio::test]
    async fn test_ipc_server_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("test.sock");

        // 1. Create IpcServer
        let server = IpcServer::bind(&socket_path).await.unwrap();
        assert!(socket_path.exists());

        // Verify socket permissions are 0600
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(&socket_path).unwrap();
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "Socket permissions should be 0600");
        }

        // 2. Connect a client
        let client_stream = ipc::connect(&socket_path).await.unwrap();
        let mut conn = server.accept().await.unwrap();

        let (mut client_reader, mut client_write) = ipc::split_stream(client_stream);

        // 3. Client sends a request, server receives it
        let request = json!({
            "jsonrpc": "2.0",
            "method": "initialize",
            "params": {"cwd": "/tmp"},
            "id": 1
        });
        let mut request_bytes = serde_json::to_vec(&request).unwrap();
        request_bytes.push(b'\n');
        client_write.write_all(&request_bytes).await.unwrap();
        client_write.flush().await.unwrap();

        let msg = conn.recv_message().await.unwrap();
        match &msg {
            JsonRpcMessage::Request(req) => {
                assert_eq!(req.method, "initialize");
                assert_eq!(req.id, RequestId::Number(1));
                assert_eq!(req.params["cwd"], "/tmp");
            }
            _ => panic!("Expected Request, got {:?}", msg),
        }

        // 4. Server sends a response, client receives it
        conn.send_response(RequestId::Number(1), json!({"capabilities": {}}))
            .await
            .unwrap();

        let mut response_line = String::new();
        client_reader.read_line(&mut response_line).await.unwrap();
        let response_msg: JsonRpcMessage = serde_json::from_str(response_line.trim()).unwrap();
        match &response_msg {
            JsonRpcMessage::Response(resp) => {
                assert_eq!(resp.id, RequestId::Number(1));
                assert_eq!(resp.result, json!({"capabilities": {}}));
            }
            _ => panic!("Expected Response, got {:?}", response_msg),
        }

        // 5. Server sends a notification, client receives it
        conn.send_notification(
            "stream/event",
            json!({"type": "assistant_chunk", "content": "Hello"}),
        )
        .await
        .unwrap();

        let mut notif_line = String::new();
        client_reader.read_line(&mut notif_line).await.unwrap();
        let notif_msg: JsonRpcMessage = serde_json::from_str(notif_line.trim()).unwrap();
        match &notif_msg {
            JsonRpcMessage::Notification(notif) => {
                assert_eq!(notif.method, "stream/event");
                assert_eq!(notif.params["type"], "assistant_chunk");
                assert_eq!(notif.params["content"], "Hello");
            }
            _ => panic!("Expected Notification, got {:?}", notif_msg),
        }
    }

    #[tokio::test]
    async fn test_ipc_connection_closed() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("closed.sock");

        let server = IpcServer::bind(&socket_path).await.unwrap();
        let client_stream = ipc::connect(&socket_path).await.unwrap();
        let mut conn = server.accept().await.unwrap();

        // Drop the client to close the connection
        drop(client_stream);

        let result = conn.recv_message().await;
        assert!(matches!(result, Err(IpcError::ConnectionClosed)));
    }

    #[tokio::test]
    async fn test_ipc_send_error_response() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("error.sock");

        let server = IpcServer::bind(&socket_path).await.unwrap();
        let client_stream = ipc::connect(&socket_path).await.unwrap();
        let mut conn = server.accept().await.unwrap();

        let (mut client_reader, _client_write) = ipc::split_stream(client_stream);

        conn.send_error(
            Some(RequestId::Number(5)),
            JSONRPC_METHOD_NOT_FOUND,
            "Method not found".into(),
        )
        .await
        .unwrap();

        let mut line = String::new();
        client_reader.read_line(&mut line).await.unwrap();
        let msg: JsonRpcMessage = serde_json::from_str(line.trim()).unwrap();
        match &msg {
            JsonRpcMessage::ErrorResponse(err) => {
                assert_eq!(err.error.code, JSONRPC_METHOD_NOT_FOUND);
                assert_eq!(err.error.message, "Method not found");
                assert_eq!(err.id, Some(RequestId::Number(5)));
            }
            _ => panic!("Expected ErrorResponse, got {:?}", msg),
        }
    }

    #[tokio::test]
    async fn test_ipc_server_socket_path() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("path.sock");

        let server = IpcServer::bind(&socket_path).await.unwrap();
        assert_eq!(server.socket_path(), socket_path);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_ipc_server_drop_cleans_up_socket() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("drop.sock");

        {
            let _server = IpcServer::bind(&socket_path).await.unwrap();
            assert!(socket_path.exists());
        }
        // After drop, socket file should be removed
        assert!(!socket_path.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_ipc_server_does_not_delete_live_socket() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("live.sock");
        let server = IpcServer::bind(&socket_path).await.unwrap();

        let result = IpcServer::bind(&socket_path).await;
        assert!(matches!(
            result,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
        ));
        assert!(socket_path.exists());

        drop(server);
    }
}
