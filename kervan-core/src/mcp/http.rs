//! HTTP-based MCP transports.
//!
//! - `http` (Streamable HTTP): one fixed endpoint; every message POSTs a
//!   JSON-RPC document and the response is either `application/json` (the
//!   reply inline) or `text/event-stream` (a stream whose events carry the
//!   reply plus any server→client messages). `Mcp-Session-Id` from the
//!   initialize response is echoed on later requests. No standing GET
//!   stream: server→client messages are only observed on POST responses
//!   (documented scope cut).
//! - `sse` (legacy HTTP+SSE): a standing GET stream carries server→client
//!   messages; the `endpoint` event announces the POST URL.
//!
//! Header values from mcp.json (`headers`) are secrets: applied to every
//! request after the fixed defaults, never logged.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use tokio::sync::{mpsc, Mutex};

use crate::discovery::mcp_config::McpServerInfo;
use crate::ipc::protocol::{JsonRpcMessage, RequestId};

use super::client::McpError;
use super::sse::{SseParser, SSE_MAX_EVENT_BYTES};
use super::transport::{Inbound, McpSender};

/// Reserved header names a per-server `headers` entry may not override.
const RESERVED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "accept",
    "mcp-session-id",
];

/// Hard ceiling on one MCP HTTP response body (#459 finding 4): the body
/// used to buffer whole with no length limit, so a single tool invocation
/// could exhaust daemon memory. A larger response is refused, not
/// truncated, since a truncated JSON-RPC reply is worse than none.
pub(crate) use super::http_guard::validate_mcp_endpoint;
use super::http_guard::{read_bounded_body, resolve_endpoint};

/// Shared reqwest client construction, mirroring the API clients' builder
/// (including the third-party-gateway HTTP/1.1 escape hatch).
/// Redirects are disabled (#459), and verified target IP addresses are pinned
/// to defeat DNS rebinding (#526).
fn http_client(target: Option<&crate::net_guard::GuardedTarget>) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("kervan-core/", env!("CARGO_PKG_VERSION")));
    if let Some(target) = target {
        if let Some(host) = target.url.host_str() {
            for addr in &target.addrs {
                builder = builder.resolve(host, *addr);
            }
        }
    }
    if crate::config::is_http1_only_env() {
        builder = builder.http1_only();
    }
    builder.build().expect("reqwest client builds")
}

/// Filter configured headers: reserved transport headers are ignored with a
/// one-line warning (no values printed — they are credentials).
fn configured_headers(
    headers: &std::collections::HashMap<String, String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if RESERVED_HEADERS.contains(&lower.as_str()) {
            crate::log_lifecycle!(
                warn,
                "[mcp] WARNING: ignoring reserved header '{lower}' in mcp.json headers"
            );
            continue;
        }
        out.push((k.clone(), v.clone()));
    }
    out
}

/// Map a non-2xx HTTP status onto the McpError semantics the supervisor
/// understands: auth failures are config problems, gone sessions are
/// lifecycle events, everything else is a protocol violation.
fn map_http_status(status: u16) -> McpError {
    match status {
        401 | 403 => McpError::Connect(format!("auth rejected (HTTP {status})")),
        404 | 410 => McpError::Closed,
        s => McpError::Protocol(format!("HTTP {s}")),
    }
}

fn map_reqwest_error(e: reqwest::Error, deadline: Duration) -> McpError {
    if e.is_timeout() {
        McpError::Timeout(deadline.as_millis() as u64)
    } else {
        McpError::Closed
    }
}

/// Bounded, secret-redacted preview of a malformed reply body (#565). A
/// dropped parse error used to leave the request pending until timeout; now
/// the operator sees a short preview without leaking a full credential.
const REPLY_PREVIEW_BYTES: usize = 512;
const REPLY_PREVIEW_CHARS: usize = 256;

fn parse_reply_body(body: &[u8]) -> Result<JsonRpcMessage, McpError> {
    serde_json::from_slice(body).map_err(|_| {
        let head = &body[..body.len().min(REPLY_PREVIEW_BYTES)];
        let preview = crate::engine::security::redact_secrets(&String::from_utf8_lossy(head))
            .chars()
            .take(REPLY_PREVIEW_CHARS)
            .collect::<String>();
        McpError::Protocol(format!("malformed JSON-RPC reply body: '{preview}'"))
    })
}

/// Drain an SSE response body into the inbound channel. Stops at stream end
/// or `deadline`; if `own_id` is set, stops right after the matching
/// response (servers close POST streams after answering; trailing events
/// are not waited for).
async fn pump_sse_response(
    response: reqwest::Response,
    tx: mpsc::Sender<Inbound>,
    own_id: Option<RequestId>,
    deadline: Duration,
) -> Result<(), McpError> {
    let mut stream = response.bytes_stream();
    let mut parser = SseParser::new();
    let pumped = tokio::time::timeout(deadline, async move {
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => {
                    parser.feed(&bytes);
                    if parser.is_poisoned() {
                        return Err(format!(
                            "SSE event exceeded the {SSE_MAX_EVENT_BYTES}-byte cap"
                        ));
                    }
                    while let Some(event) = parser.next_event() {
                        let named_ok = matches!(event.event.as_deref(), None | Some("message"));
                        if !named_ok {
                            continue;
                        }
                        let Ok(msg) = serde_json::from_str::<JsonRpcMessage>(&event.data) else {
                            continue; // non-JSON event: skip (banner tolerance)
                        };
                        let done = match (&msg, &own_id) {
                            (JsonRpcMessage::Response(r), Some(id)) => &r.id == id,
                            (JsonRpcMessage::ErrorResponse(e), Some(id)) => {
                                e.id.as_ref() == Some(id)
                            }
                            _ => false,
                        };
                        if tx.send(Inbound::Message(msg)).await.is_err() || done {
                            return Ok(());
                        }
                    }
                }
                Err(_) => return Ok(()),
            }
        }
        Ok(())
    })
    .await;
    match pumped {
        Ok(Ok(())) | Err(_) => Ok(()),
        Ok(Err(message)) => Err(McpError::Protocol(message)),
    }
}

// ─── Streamable HTTP (server_type "http") ─────────────────────────────────

struct StreamableSender {
    http: reqwest::Client,
    endpoint: String,
    headers: Vec<(String, String)>,
    /// `Mcp-Session-Id` captured from the initialize response.
    session: std::sync::Mutex<Option<String>>,
    /// The inbound channel. Held so the channel stays open between calls;
    /// taken on a fatal send error so a dead server surfaces as channel end
    /// (the client then reports the connection gone).
    tx: Mutex<Option<mpsc::Sender<Inbound>>>,
}

#[async_trait]
impl McpSender for StreamableSender {
    async fn send(&self, msg: &JsonRpcMessage, deadline: Duration) -> Result<(), McpError> {
        let body = serde_json::to_vec(msg)?;
        let own_id = match msg {
            JsonRpcMessage::Request(r) => Some(r.id.clone()),
            _ => None,
        };
        let mut req = self
            .http
            .post(&self.endpoint)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .timeout(deadline)
            .body(body);
        if let Some(sid) = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            req = req.header("Mcp-Session-Id", sid);
        }
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        let response = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                let mapped = map_reqwest_error(e, deadline);
                if matches!(mapped, McpError::Closed) {
                    // Unreachable server: end the channel so the connection
                    // is reported dead instead of silently staying Ready.
                    self.tx.lock().await.take();
                }
                return Err(mapped);
            }
        };
        if let Some(sid) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(sid.to_string());
        }
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let mapped = map_http_status(status);
            if matches!(mapped, McpError::Closed) {
                self.tx.lock().await.take();
            }
            return Err(mapped);
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if content_type.starts_with("text/event-stream") {
            let tx = self.tx_channel().await?;
            pump_sse_response(response, tx, own_id, deadline).await?;
            Ok(())
        } else {
            let body = read_bounded_body(response, deadline, map_reqwest_error).await?;
            if body.is_empty() {
                return Ok(()); // 202-style accepted notification
            }
            let reply = parse_reply_body(&body)?;
            let tx = self.tx_channel().await?;
            let _ = tx.send(Inbound::Message(reply)).await;
            Ok(())
        }
    }

    /// Best-effort session termination.
    async fn close(&self) {
        *self.tx.lock().await = None;
        let sid = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut req = self
            .http
            .delete(&self.endpoint)
            .timeout(Duration::from_secs(2));
        if let Some(sid) = sid {
            req = req.header("Mcp-Session-Id", sid);
        }
        let _ = req.send().await;
    }
}

impl StreamableSender {
    /// A live channel handle for pumps/inline replies. `None` after a fatal
    /// error or close — callers drop their message (the client is gone).
    async fn tx_channel(&self) -> Result<mpsc::Sender<Inbound>, McpError> {
        self.tx.lock().await.clone().ok_or(McpError::Closed)
    }
}

/// Open a Streamable HTTP connection (server_type `http`).
///
/// Endpoint validation and address pinning happen HERE, not only at the
/// caller (#565): a new call site cannot re-open SSRF/DNS-rebinding by
/// handing in an unvalidated target.
pub(crate) async fn streamable_http(
    spec: &McpServerInfo,
) -> Result<(Arc<dyn McpSender>, mpsc::Receiver<Inbound>), McpError> {
    let url = spec
        .url
        .as_deref()
        .ok_or_else(|| McpError::Connect("http server missing url".to_string()))?;
    let target = validate_mcp_endpoint(url, !spec.project_scope).await?;
    let (tx, rx) = mpsc::channel(64);
    let sender = Arc::new(StreamableSender {
        http: http_client(target.as_ref()),
        endpoint: url.to_string(),
        headers: configured_headers(&spec.headers),
        session: std::sync::Mutex::new(None),
        tx: Mutex::new(Some(tx)),
    });
    Ok((sender, rx))
}

// ─── Legacy HTTP+SSE (server_type "sse") ──────────────────────────────────

struct SseSender {
    http: reqwest::Client,
    /// POST URL announced by the `endpoint` event.
    post_url: String,
    headers: Vec<(String, String)>,
    /// Abort handle for the standing GET stream: closing it ends the
    /// inbound channel, which is how the client learns the connection died.
    get_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Channel handle for servers that answer POSTs inline instead of on
    /// the GET stream.
    tx: Arc<Mutex<Option<mpsc::Sender<Inbound>>>>,
}

#[async_trait]
impl McpSender for SseSender {
    async fn send(&self, msg: &JsonRpcMessage, deadline: Duration) -> Result<(), McpError> {
        let body = serde_json::to_vec(msg)?;
        let mut req = self
            .http
            .post(&self.post_url)
            .header("Content-Type", "application/json")
            .timeout(deadline)
            .body(body);
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        let response = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                let mapped = map_reqwest_error(e, deadline);
                if matches!(mapped, McpError::Closed) {
                    self.close().await;
                }
                return Err(mapped);
            }
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let mapped = map_http_status(status);
            if matches!(mapped, McpError::Closed) {
                self.close().await;
            }
            return Err(mapped);
        }
        // Per the legacy wire format the POST answer is 202 with an empty
        // body; replies arrive on the GET stream. Some servers answer
        // inline — pump that too so the shared demux sees it either way.
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if content_type.is_empty()
            || content_type.starts_with("text/plain")
            || content_type.starts_with("application/json")
        {
            let body = read_bounded_body(response, deadline, map_reqwest_error).await?;
            if body.is_empty() {
                return Ok(());
            }
            let reply = parse_reply_body(&body)?;
            let tx = self.tx_channel().await?;
            let _ = tx.send(Inbound::Message(reply)).await;
        } else if content_type.starts_with("text/event-stream") {
            // Reply-bearing POST stream: same treatment as streamable.
            let tx = self.tx_channel().await?;
            pump_sse_response(response, tx, None, deadline).await?;
        }
        Ok(())
    }

    async fn close(&self) {
        *self.tx.lock().await = None;
        if let Some(handle) = self.get_task.lock().await.take() {
            handle.abort();
        }
    }
}

impl SseSender {
    async fn tx_channel(&self) -> Result<mpsc::Sender<Inbound>, McpError> {
        self.tx.lock().await.clone().ok_or(McpError::Closed)
    }
}

/// Open a legacy HTTP+SSE connection (server_type `sse`): open the GET
/// stream, wait for the `endpoint` event (bounded by `startup_timeout`),
/// then return the sender plus the inbound channel fed by the GET stream.
pub(crate) async fn legacy_sse(
    spec: &McpServerInfo,
    startup_timeout: Duration,
) -> Result<(Arc<dyn McpSender>, mpsc::Receiver<Inbound>), McpError> {
    let url = spec
        .url
        .as_deref()
        .ok_or_else(|| McpError::Connect("sse server missing url".to_string()))?;
    // SSRF guard on the configured endpoint (#459 finding 1, #526 finding 3): scheme and
    // resolved address set validated once; address set is pinned into the client
    // so no subsequent request can rebind to private IP ranges.
    let target = validate_mcp_endpoint(url, !spec.project_scope).await?;
    let http = http_client(target.as_ref());
    // No per-request timeout here: this response IS the standing stream
    // (reqwest request timeouts cover the body too, which would kill the
    // session after the handshake budget). Endpoint negotiation below is
    // bounded by an explicit outer timeout instead.
    let mut get = http.get(url).header("Accept", "text/event-stream");
    for (k, v) in configured_headers(&spec.headers) {
        get = get.header(k, v);
    }
    let response = get
        .send()
        .await
        .map_err(|e| map_reqwest_error(e, startup_timeout))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(map_http_status(status));
    }

    // Read events until `endpoint` announces the POST URL.
    let mut stream = response.bytes_stream();
    let mut parser = SseParser::new();
    let post_url = tokio::time::timeout(startup_timeout, async {
        loop {
            let Some(chunk) = stream.next().await else {
                return Err(McpError::Closed);
            };
            let bytes = chunk.map_err(|e| map_reqwest_error(e, startup_timeout))?;
            parser.feed(&bytes);
            if parser.is_poisoned() {
                return Err(McpError::Protocol(format!(
                    "SSE event exceeded the {SSE_MAX_EVENT_BYTES}-byte cap"
                )));
            }
            while let Some(event) = parser.next_event() {
                if event.event.as_deref() == Some("endpoint") {
                    return resolve_endpoint(url, &event.data).map_err(McpError::Connect);
                }
            }
        }
    })
    .await
    .map_err(|_| McpError::Timeout(startup_timeout.as_millis() as u64))??;

    let (tx, rx) = mpsc::channel::<Inbound>(64);
    let get_tx = tx.clone();
    let tx_holder = Arc::new(Mutex::new(Some(tx)));
    let tx_holder_for_get = Arc::clone(&tx_holder);
    let get_task = tokio::spawn(async move {
        let tx = get_tx;
        // Standing inbound pump: the session's reply channel.
        let _ = tokio::time::timeout(Duration::from_secs(u64::MAX / 2), async {
            while let Some(chunk) = stream.next().await {
                match chunk {
                    Ok(bytes) => {
                        parser.feed(&bytes);
                        if parser.is_poisoned() {
                            // The oversized event carried the reply: fail every
                            // waiter instead of letting them time out (#565).
                            let _ = tx
                                .send(Inbound::Fatal(format!(
                                    "SSE event exceeded the {SSE_MAX_EVENT_BYTES}-byte cap"
                                )))
                                .await;
                            return;
                        }
                        while let Some(event) = parser.next_event() {
                            if event.event.as_deref() == Some("endpoint") {
                                continue; // already handled
                            }
                            let Ok(msg) = serde_json::from_str::<JsonRpcMessage>(&event.data)
                            else {
                                continue;
                            };
                            if tx.send(Inbound::Message(msg)).await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(_) => return,
                }
            }
        })
        .await;
        // When GET stream ends or fails, drop tx in SseSender so the receiver detects EOF (#526)
        tx_holder_for_get.lock().await.take();
    });

    let sender = Arc::new(SseSender {
        http,
        post_url,
        headers: configured_headers(&spec.headers),
        get_task: Mutex::new(Some(get_task)),
        tx: tx_holder,
    });
    Ok((sender, rx))
}

#[cfg(test)]
mod tests {
    use super::super::transport::http_harness::{FakeServer, Request, Response};
    use super::*;
    use crate::mcp::MCP_PROTOCOL_VERSION_HTTP;
    use serde_json::{json, Value};
    use std::collections::HashMap;

    const INIT_RESULT: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"fake","version":"1"}}}"#;

    /// Unwrap the message half of an inbound event; a fatal error in a test
    /// means a transport bug, not an expected outcome.
    fn message_of(event: Option<Inbound>) -> JsonRpcMessage {
        match event.expect("inbound event") {
            Inbound::Message(msg) => msg,
            Inbound::Fatal(msg) => panic!("unexpected fatal transport error: {msg}"),
        }
    }

    fn init_body() -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "initialize",
            "params": {"protocolVersion": MCP_PROTOCOL_VERSION_HTTP, "capabilities": {}, "clientInfo": {}},
            "id": 1
        })
    }

    fn http_spec(url: &str) -> McpServerInfo {
        McpServerInfo {
            name: "httpdemo".to_string(),
            command: None,
            project_scope: false,
            args: vec![],
            server_type: "http".to_string(),
            url: Some(url.to_string()),
            disabled: false,
            source: "user".to_string(),
            config_path: "test".to_string(),
            env: HashMap::new(),
            headers: {
                let mut h = HashMap::new();
                h.insert("Authorization".to_string(), "Bearer tok-123".to_string());
                h
            },
        }
    }

    /// Inline-JSON streamable server: initialize → result with session id,
    /// tools/list → one tool, recording every request it sees.
    async fn streamable_json_server() -> (FakeServer, Arc<tokio::sync::Mutex<Vec<Request>>>) {
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let seen_for_handler = Arc::clone(&seen);
        let server = FakeServer::start(Arc::new(move |req: Request| {
            let seen = Arc::clone(&seen_for_handler);
            let is_init = req.body_str().contains("\"method\":\"initialize\"");
            let session_headers = if is_init {
                vec![("Mcp-Session-Id".to_string(), "sid-42".to_string())]
            } else {
                vec![]
            };
            // The future that records the request must not block the
            // response, so recording happens through a try_lock-free clone
            // into the shared vec below (handler is sync; the vec mutex is
            // std-backed via blocking lock).
            let body = if is_init {
                INIT_RESULT.to_string()
            } else if req.body_str().contains("\"method\":\"tools/list\"") {
                "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"t\",\"inputSchema\":{}}]}}".to_string()
            } else {
                "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"done\"}]}}".to_string()
            };
            let _ = seen; // recording handled by harness `seen`
            Response::Full {
                status: 200,
                content_type: "application/json",
                headers: session_headers,
                body: body.into_bytes(),
            }
        }));
        (server, seen)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn streamable_json_roundtrip_with_session_and_headers() {
        let (server, _seen) = streamable_json_server().await;
        let spec = http_spec(&format!("{}/mcp", server.url));
        let (sender, mut rx) = streamable_http(&spec).await.unwrap();

        // Handshake over the transport.
        sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(init_body()).unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let init_reply = message_of(rx.recv().await);
        match init_reply {
            JsonRpcMessage::Response(r) => {
                assert_eq!(r.id, RequestId::Number(1));
            }
            other => panic!("expected response, got {other:?}"),
        }

        sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(json!({
                    "jsonrpc": "2.0", "method": "tools/list", "params": {}, "id": 2
                }))
                .unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let list_reply = message_of(rx.recv().await);
        match list_reply {
            JsonRpcMessage::Response(r) => {
                assert!(r.result["tools"].as_array().unwrap().len() == 1);
            }
            other => panic!("expected response, got {other:?}"),
        }

        // The server must have seen the configured auth header and, on the
        // second request, the session id.
        let recorded = server.record().await;
        assert!(recorded[0].header("authorization") == Some("Bearer tok-123"));
        assert_eq!(recorded[1].header("mcp-session-id"), Some("sid-42"));

        sender.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn streamable_sse_response_is_demuxed() {
        let server = FakeServer::start(Arc::new(|req: Request| {
            let body = req.body_str();
            if body.contains("\"method\":\"initialize\"") {
                return Response::json(200, INIT_RESULT.to_string());
            }
            // tools/call answered as an SSE stream.
            Response::Sse {
                status: 200,
                chunks: vec![
                    b"event: message\ndata: ".to_vec(),
                    b"{\"jsonrpc\":\"2.0\",\"id\":9,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"streamed\"}]}}\n\n".to_vec(),
                ],
            }
        }));
        let spec = http_spec(&format!("{}/mcp", server.url));
        let (sender, mut rx) = streamable_http(&spec).await.unwrap();
        sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(json!({
                    "jsonrpc": "2.0", "method": "tools/call", "params": {}, "id": 9
                }))
                .unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let reply = message_of(rx.recv().await);
        match reply {
            JsonRpcMessage::Response(r) => {
                assert_eq!(r.result["content"][0]["text"], json!("streamed"));
            }
            other => panic!("expected response, got {other:?}"),
        }
        sender.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn auth_rejection_maps_to_connect() {
        let server = FakeServer::start(Arc::new(|_req: Request| {
            Response::json(401, "{\"error\":\"unauthorized\"}".to_string())
        }));
        let spec = http_spec(&format!("{}/mcp", server.url));
        let (sender, _rx) = streamable_http(&spec).await.unwrap();
        let err = sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(init_body()).unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, McpError::Connect(_)), "got {err}");
        sender.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unreachable_server_maps_to_closed_and_ends_channel() {
        // Port 1 on localhost is reliably closed in test environments.
        let spec = http_spec("http://127.0.0.1:1/mcp");
        let (sender, mut rx) = streamable_http(&spec).await.unwrap();
        let err = sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(init_body()).unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, McpError::Closed), "got {err}");
        // The channel must end so the supervisor learns the connection died.
        assert!(rx.recv().await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn legacy_sse_endpoint_negotiation_and_post() {
        let server = FakeServer::start(Arc::new(|req: Request| {
            if req.method == "GET" {
                // CRLF throughout to exercise the parser normalization.
                return Response::Sse {
                    status: 200,
                    chunks: vec![
                        b"event: endpoint\r\ndata: /msg?sid=1\r\n\r\n".to_vec(),
                        b"event: message\r\ndata: {\"jsonrpc\":\"2.0\",\"id\":5,\"result\":{\"tools\":[{\"name\":\"t\",\"inputSchema\":{}}]}}\r\n\r\n".to_vec(),
                    ],
                };
            }
            assert_eq!(
                req.path, "/msg?sid=1",
                "POST must land on the announced endpoint"
            );
            Response::Full {
                status: 202,
                content_type: "text/plain",
                headers: vec![],
                body: Vec::new(),
            }
        }));
        let mut spec = http_spec(&format!("{}/sse", server.url));
        spec.server_type = "sse".to_string();
        let (sender, mut rx) = {
            let (sender, rx) = super::legacy_sse(&spec, Duration::from_secs(5))
                .await
                .unwrap();
            (sender, rx)
        };
        sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(json!({
                    "jsonrpc": "2.0", "method": "tools/list", "params": {}, "id": 5
                }))
                .unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        // The reply arrives on the GET stream.
        let reply = message_of(rx.recv().await);
        match reply {
            JsonRpcMessage::Response(r) => assert_eq!(r.id, RequestId::Number(5)),
            other => panic!("expected response, got {other:?}"),
        }
        sender.close().await;
    }

    #[test]
    fn resolve_endpoint_variants() {
        // Same-origin absolute and relative endpoint announcements resolve.
        assert_eq!(
            resolve_endpoint("http://h:80/base", "/msg?sid=1").unwrap(),
            "http://h/msg?sid=1"
        );
        assert_eq!(
            resolve_endpoint("http://h:80/base/", "msg").unwrap(),
            "http://h/base/msg"
        );
        assert_eq!(
            resolve_endpoint("http://h:80/base", "http://h:80/other").unwrap(),
            "http://h/other"
        );
        // #459 finding 2: a cross-origin endpoint would receive every later
        // POST with the configured credential headers — refused outright.
        let err = resolve_endpoint("http://h:80/base", "http://other/x")
            .expect_err("cross-origin endpoint must be refused");
        assert!(err.contains("cross-origin"), "names the refusal: {err}");
    }

    #[test]
    fn reserved_headers_filtered() {
        let mut headers = HashMap::new();
        headers.insert("Authorization".to_string(), "x".to_string());
        headers.insert("Content-Type".to_string(), "evil".to_string());
        let filtered = configured_headers(&headers);
        assert_eq!(
            filtered,
            vec![("Authorization".to_string(), "x".to_string())]
        );
    }

    /// #565: a non-empty 2xx body that is not JSON-RPC must fail the send
    /// with a protocol error carrying a bounded, redacted preview.
    #[tokio::test]
    async fn unparsable_reply_is_protocol_error_with_bounded_preview() {
        let secret = "sk-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let server = FakeServer::start(Arc::new(move |_req: Request| {
            Response::json(
                200,
                format!("{secret} {}", "x".repeat(REPLY_PREVIEW_BYTES * 2)),
            )
        }));
        let spec = http_spec(&format!("{}/mcp", server.url));
        let (sender, _rx) = streamable_http(&spec).await.unwrap();
        let err = sender
            .send(
                &serde_json::from_value::<JsonRpcMessage>(init_body()).unwrap(),
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        match err {
            McpError::Protocol(msg) => {
                assert!(msg.contains("malformed JSON-RPC reply body"), "got {msg}");
                assert!(
                    msg.len() < REPLY_PREVIEW_CHARS + 64,
                    "preview must be bounded, got {} chars",
                    msg.len()
                );
                assert!(
                    !msg.contains(secret),
                    "credential leaked into preview: {msg}"
                );
            }
            other => panic!("expected Protocol, got {other}"),
        }
        sender.close().await;
    }

    /// #565: an oversized SSE event poisons the parser and the send fails
    /// with a protocol error instead of leaving the request to time out.
    ///
    /// The send is retried (#911): under full-suite parallelism on Windows
    /// the loopback transport can tear the response stream down before the
    /// oversized event reaches the parser — measured as a reqwest body
    /// decode error while the fake server had already written every chunk
    /// and shut down cleanly — and the pump's deliberate
    /// degrade-to-accepted arms turn that into `Ok(())`. Those arms are
    /// legitimate production resolution paths, so each attempt tolerates
    /// them; what the test pins is the per-attempt contract "poison on
    /// arrival → protocol error". A pump/parser regression never produces
    /// a protocol error at all, so it fails on every attempt, while a
    /// transport fault passes on the first attempt whose bytes arrive.
    #[tokio::test(flavor = "multi_thread")]
    async fn sse_overflow_surfaces_protocol_error() {
        for attempt in 0..3 {
            let server = FakeServer::start(Arc::new(|_req: Request| Response::Sse {
                status: 200,
                chunks: vec![
                    b"event: message\ndata: ".to_vec(),
                    vec![b'x'; SSE_MAX_EVENT_BYTES + 1024],
                    b"\n\n".to_vec(),
                ],
            }));
            let spec = http_spec(&format!("{}/mcp", server.url));
            let (sender, _rx) = streamable_http(&spec).await.unwrap();
            let sent = sender
                .send(
                    &serde_json::from_value::<JsonRpcMessage>(init_body()).unwrap(),
                    Duration::from_secs(30),
                )
                .await;
            sender.close().await;
            drop(server);
            match sent {
                Err(err) => {
                    assert!(
                        matches!(err, McpError::Protocol(_)),
                        "attempt {attempt}: got {err}"
                    );
                    return;
                }
                // The pump resolved to "accepted" — a transport fault, not
                // the behavior under test: any of its three Ok arms (stream
                // torn down before the oversized event arrived, a mid-stream
                // chunk error, or the deadline elapsing mid-body) can fire
                // under full-suite load. Re-roll on a fresh server; the last
                // attempt must not be tolerated.
                Ok(()) if attempt < 2 => continue,
                Ok(()) => {
                    panic!("attempt {attempt}: oversized SSE event surfaced no protocol error")
                }
            }
        }
    }

    /// #565: validation lives inside `streamable_http`, so a new caller
    /// cannot re-open SSRF by handing in an unvalidated target.
    #[tokio::test]
    async fn streamable_http_rejects_unvalidated_endpoint() {
        let spec = http_spec("file:///etc/passwd");
        let err = streamable_http(&spec)
            .await
            .err()
            .expect("expected rejection");
        assert!(matches!(err, McpError::Connect(_)), "got {err}");

        // A project-scoped server pointing at loopback is refused by the
        // private-range guard that used to live only in the caller.
        let mut spec = http_spec("http://127.0.0.1:9999/mcp");
        spec.project_scope = true;
        let err = streamable_http(&spec)
            .await
            .err()
            .expect("expected rejection");
        assert!(matches!(err, McpError::Connect(_)), "got {err}");
    }
}
