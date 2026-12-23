//! Fake daemon side of the live `/ws` bridge harness.

use kervan_core::ipc::protocol::{JsonRpcMessage, JsonRpcRequest, JSONRPC_SESSION_BUSY};
use kervan_core::ipc::server::IpcServer;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

static DAEMON_COUNTER: AtomicU64 = AtomicU64::new(0);

pub const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Default)]
pub struct Logs {
    pub methods: Mutex<Vec<String>>,
    pub prompts: Mutex<Vec<String>>,
}

impl Logs {
    pub fn saw_method(&self, method: &str) -> bool {
        self.methods
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|seen| seen == method)
    }

    pub fn prompts(&self) -> Vec<String> {
        self.prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

pub struct FakeDaemon {
    pub socket: PathBuf,
    pub logs: Arc<Logs>,
    task: JoinHandle<()>,
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeDaemon {
    pub async fn start(runtime: &Path, workspace: &Path) -> Self {
        let id = DAEMON_COUNTER.fetch_add(1, Ordering::Relaxed);
        let socket = runtime.join(format!("kervan-ws-bridge-{}-{id}.sock", std::process::id()));
        let server = IpcServer::bind(&socket).await.expect("bind fake daemon");
        let logs = Arc::new(Logs::default());
        let meta = json!({
            "pid": std::process::id(),
            "cwd": workspace.to_string_lossy(),
            "session_id": "session-1",
            "socket": socket.to_string_lossy(),
            "started_at": "2026-12-21T00:00:00Z",
        });
        std::fs::write(runtime.join("kervan.json"), meta.to_string()).expect("write meta");
        let task_logs = Arc::clone(&logs);
        let task = tokio::spawn(async move {
            let next = Arc::new(AtomicI64::new(1));
            loop {
                let Ok(connection) = server.accept().await else {
                    break;
                };
                let id = next.fetch_add(1, Ordering::SeqCst);
                let logs = Arc::clone(&task_logs);
                tokio::spawn(async move { serve_connection(connection, id, logs).await });
            }
        });
        Self { socket, logs, task }
    }
}

async fn serve_connection(
    mut conn: kervan_core::ipc::server::IpcConnection,
    own_id: i64,
    logs: Arc<Logs>,
) {
    loop {
        let Ok(JsonRpcMessage::Request(request)) = conn.recv_message().await else {
            break;
        };
        if respond(&mut conn, request, own_id, &logs).await.is_err() {
            break;
        }
    }
}

async fn respond(
    conn: &mut kervan_core::ipc::server::IpcConnection,
    request: JsonRpcRequest,
    own_id: i64,
    logs: &Logs,
) -> std::io::Result<()> {
    let method = request.method.clone();
    logs.methods
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(method.clone());
    match method.as_str() {
        "initialize" => {
            let cwd = request
                .params
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("");
            let session = request
                .params
                .get("shared_session_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if cwd.ends_with("/untrusted") && session != "home" {
                return conn
                    .send_error_with_data(
                        Some(request.id),
                        -32003,
                        "workspace not trusted".to_owned(),
                        json!({ "code": "workspace_untrusted", "canonical_path": cwd }),
                    )
                    .await;
            }
            conn.send_response(
                request.id,
                json!({
                    "client_id": own_id,
                    "session_id": "session-1",
                    "model": "test-model",
                    "config_path": "/tmp/kervan/config.json",
                    "kervan_home": "/tmp/kervan",
                }),
            )
            .await
        }
        "session.info" => {
            conn.send_response(
                request.id,
                json!({ "session_id": "session-1", "turn_busy": false }),
            )
            .await
        }
        "submitMessage" => {
            let prompt = request
                .params
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            logs.prompts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(prompt.clone());
            if prompt == "busy" {
                conn.send_error_with_data(
                    Some(request.id),
                    JSONRPC_SESSION_BUSY,
                    "Session busy: another turn is running".to_owned(),
                    json!({ "busy": true }),
                )
                .await
            } else if prompt.starts_with("[smartui:form] ") {
                conn.send_response(request.id, json!({ "status": "done" }))
                    .await
            } else {
                conn.send_notification(
                    "stream/event",
                    json!({ "type": "assistant_chunk", "client_id": own_id, "content": prompt }),
                )
                .await?;
                conn.send_notification(
                    "stream/event",
                    json!({ "type": "result", "client_id": own_id }),
                )
                .await?;
                conn.send_response(request.id, json!({ "status": "done" }))
                    .await
            }
        }
        "mailbox.list" => {
            conn.send_response(
                request.id,
                json!({
                    "folders": { "inbox": [], "outbox": [], "queued": [], "expired": [] },
                    "generated_at": 7,
                }),
            )
            .await
        }
        "projectsList" => {
            conn.send_response(
                request.id,
                json!({ "projects": [{ "id": "p1", "path": "/w", "description": "demo" }] }),
            )
            .await
        }
        "abort" => conn.send_response(request.id, json!({ "ok": true })).await,
        "compact" => {
            conn.send_response(request.id, json!({ "summary": "compacted" }))
                .await
        }
        "trust.add" => {
            conn.send_response(
                request.id,
                json!({ "entry": { "path": "/trusted", "scope": "read-only" } }),
            )
            .await
        }
        _ => {
            conn.send_response(request.id, json!({ "ok": true, "method": method }))
                .await
        }
    }
}
