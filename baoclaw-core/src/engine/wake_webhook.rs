//! Authenticated HTTP webhook listener that maps inbound requests to wake
//! subscription triggers.
//!
//! `POST /wake/<subscription-name-or-id>` with a JSON (or plain text) body
//! fires that subscription with a `webhook` event carrying the body as
//! payload — the external trigger path (e.g. a code-hosting pull-request
//! event) that OS crontab polling used to serve.
//!
//! The listener is opt-in via the `wake.webhook_bind` config knob and fails
//! closed: every request is rejected unless the daemon was started with
//! `BAOCLAW_WAKE_WEBHOOK_TOKEN` set and the request presents the same
//! token. The token is read from the environment only — it is never stored
//! in config files.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use super::wake::{WakeEvent, WakeManager};

/// Environment variable carrying the webhook bearer token. Unset = every
/// request is rejected.
pub const WEBHOOK_TOKEN_ENV: &str = "BAOCLAW_WAKE_WEBHOOK_TOKEN";
/// Maximum accepted request body (larger payloads are rejected with 413).
pub const MAX_WEBHOOK_BODY_BYTES: usize = 256 * 1024;
/// Maximum accepted request head (request line + headers).
const MAX_HEAD_BYTES: usize = 16 * 1024;
/// Per-read timeout; a silent client cannot hold a connection open.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Cap on simultaneously open connections — each spawns a task before
/// authentication, so the count must stay bounded.
const MAX_CONCURRENT_CONNS: usize = 64;

/// `None` stays `None`; a set-but-empty or whitespace token is treated as
/// unset so a misconfigured environment cannot mint an empty credential.
fn effective_token(token: Option<String>) -> Option<String> {
    token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Bind the webhook listener and serve forever. Called from the daemon's
/// startup when `wake.webhook_bind` is configured.
pub async fn start_webhook_listener(
    addr: SocketAddr,
    token: Option<String>,
    wake: Arc<WakeManager>,
) -> std::io::Result<()> {
    let token = effective_token(token);
    let listener = TcpListener::bind(addr).await?;
    if token.is_some() {
        eprintln!("Wake: webhook listener on {}", listener.local_addr()?);
    } else {
        eprintln!(
            "Wake: webhook listener on {} but {} is not set — every request will be rejected",
            listener.local_addr()?,
            WEBHOOK_TOKEN_ENV
        );
    }
    serve(listener, token, wake).await;
    Ok(())
}

/// Serve webhook requests on an already-bound listener (test seam).
pub async fn serve(listener: TcpListener, token: Option<String>, wake: Arc<WakeManager>) {
    let token = effective_token(token);
    let conn_slots = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                let Ok(permit) = Arc::clone(&conn_slots).try_acquire_owned() else {
                    // Over capacity: shed the connection before reading.
                    drop(stream);
                    continue;
                };
                let wake = Arc::clone(&wake);
                let token = token.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let _ = handle_conn(stream, peer, token, wake).await;
                });
            }
            Err(error) => {
                eprintln!("Wake: webhook accept failed: {error}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle_conn(
    mut stream: TcpStream,
    peer: SocketAddr,
    token: Option<String>,
    wake: Arc<WakeManager>,
) -> std::io::Result<()> {
    let head = match read_head(&mut stream).await {
        Ok(head) => head,
        Err(_) => return Ok(()), // silent drop on timeout/garbage
    };

    // Bytes past the header terminator are already-read body content; they
    // must feed read_body instead of being dropped.
    let head_len = find_head_end(&head).unwrap_or(head.len());
    let mut leftover = head[head_len..].to_vec();

    macro_rules! respond {
        ($status:expr, $reason:expr, $body:expr) => {{
            let _ = stream
                .write_all(&http_response($status, $reason, &$body))
                .await;
            let _ = stream.shutdown().await;
        }};
    }

    let request = match parse_request(&head) {
        Ok(request) => request,
        Err((status, reason)) => {
            let body = serde_json::json!({ "error": reason.to_lowercase() }).to_string();
            respond!(status, reason, body);
            return Ok(());
        }
    };

    // Fail closed: without a configured token nothing passes.
    let Some(expected) = token.as_deref() else {
        let body = serde_json::json!({ "error": "webhook token not configured" }).to_string();
        respond!(403, "Forbidden", body);
        return Ok(());
    };
    if !authorized(&request, expected) {
        eprintln!("Wake: webhook auth rejected from {peer}");
        let body = serde_json::json!({ "error": "invalid token" }).to_string();
        respond!(401, "Unauthorized", body);
        return Ok(());
    }

    // resolve first so an unknown subscription is a clean 404.
    if wake.resolve_subscription(&request.target).await.is_err() {
        let body = serde_json::json!({
            "error": format!("no wake subscription named '{}'", request.target)
        })
        .to_string();
        respond!(404, "Not Found", body);
        return Ok(());
    }

    let body = match read_body(&mut stream, request.content_length, &mut leftover).await {
        Ok(body) => body,
        Err((status, reason)) => {
            let body = serde_json::json!({ "error": reason.to_lowercase() }).to_string();
            respond!(status, reason, body);
            return Ok(());
        }
    };

    let payload = serde_json::from_slice::<serde_json::Value>(&body)
        .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&body).to_string()));
    let event = WakeEvent {
        kind: "webhook".to_string(),
        source: request.target.clone(),
        summary: body_summary(&payload),
        payload,
    };

    match Arc::clone(&wake).trigger(&request.target, event).await {
        Ok(()) => {
            let body = serde_json::json!({
                "triggered": true,
                "subscription": request.target
            })
            .to_string();
            respond!(202, "Accepted", body);
        }
        Err(reason) => {
            let (status, code) = if reason.contains("rate limited") {
                (429, "rate_limited")
            } else {
                (409, "skipped")
            };
            let body = serde_json::json!({ "triggered": false, "reason": code }).to_string();
            respond!(
                status,
                if status == 429 {
                    "Too Many Requests"
                } else {
                    "Conflict"
                },
                body
            );
        }
    }
    Ok(())
}

// ── HTTP plumbing (minimal, request-scoped) ──

struct WebRequest {
    /// Subscription name/ID decoded from the /wake/<target> path.
    target: String,
    auth_header: Option<String>,
    explicit_token_header: Option<String>,
    content_length: Option<usize>,
}

impl std::fmt::Debug for WebRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Token-bearing fields are elided so test failures never print them.
        f.debug_struct("WebRequest")
            .field("target", &self.target)
            .field("authorized", &self.auth_header.is_some())
            .field("content_length", &self.content_length)
            .finish()
    }
}

async fn read_head(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if find_head_end(&buf).is_some() {
            return Ok(buf);
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "head too large",
            ));
        }
        let n = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut chunk))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "read timeout"))??;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before head completed",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

type ParseError = (u16, &'static str);

fn parse_request(head: &[u8]) -> Result<WebRequest, ParseError> {
    let head_str = std::str::from_utf8(head).map_err(|_| (400u16, "Bad Request"))?;
    let mut lines = head_str.split("\r\n");
    let request_line = lines.next().ok_or((400, "Bad Request"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or((400, "Bad Request"))?.to_string();
    let target_with_query = parts.next().ok_or((400, "Bad Request"))?;

    if method != "POST" {
        return Err((405, "Method Not Allowed"));
    }

    // The query string is stripped and ignored: the token must travel in a
    // header, never in a URL that proxies and logs record verbatim.
    let path = target_with_query
        .split('?')
        .next()
        .unwrap_or(target_with_query);
    let target = path
        .strip_prefix("/wake/")
        .map(percent_decode)
        .filter(|t| !t.is_empty())
        .ok_or((404, "Not Found"))?;

    let mut auth_header = None;
    let mut explicit_token_header = None;
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "authorization" => auth_header = Some(value.to_string()),
            "x-baoclaw-token" => explicit_token_header = Some(value.to_string()),
            "content-length" => {
                content_length = value.parse::<usize>().ok();
            }
            "transfer-encoding" => {
                chunked = value.to_ascii_lowercase().contains("chunked");
            }
            _ => {}
        }
    }

    if chunked {
        return Err((400, "Chunked Encoding Not Supported"));
    }
    if content_length.is_none() {
        return Err((411, "Length Required"));
    }

    Ok(WebRequest {
        target,
        auth_header,
        explicit_token_header,
        content_length,
    })
}

async fn read_body(
    stream: &mut TcpStream,
    content_length: Option<usize>,
    leftover: &mut Vec<u8>,
) -> Result<Vec<u8>, ParseError> {
    let length = content_length.ok_or((411, "Length Required"))?;
    if length > MAX_WEBHOOK_BODY_BYTES {
        return Err((413, "Payload Too Large"));
    }
    // Consume what read_head already buffered past the header first.
    let mut body: Vec<u8> = leftover.drain(..length.min(leftover.len())).collect();
    if body.len() < length {
        let mut rest = vec![0u8; length - body.len()];
        let read = tokio::time::timeout(READ_TIMEOUT, stream.read_exact(&mut rest))
            .await
            .map_err(|_| (408u16, "Request Timeout"))?
            .map_err(|_| (400u16, "Bad Request"))?;
        if read != rest.len() {
            return Err((400, "Bad Request"));
        }
        body.extend_from_slice(&rest);
    }
    Ok(body)
}

/// Token match across the accepted header transports. Comparison folds XOR
/// over the byte pairs so timing does not reveal a prefix match.
fn authorized(request: &WebRequest, expected: &str) -> bool {
    let bearer = request.auth_header.as_deref().and_then(|value| {
        let stripped = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))?;
        Some(stripped.trim())
    });
    [
        bearer,
        request.explicit_token_header.as_deref().map(str::trim),
    ]
    .into_iter()
    .flatten()
    .any(|present| timing_safe_eq(present.as_bytes(), expected.as_bytes()))
}

fn timing_safe_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Minimal percent-decoding for path targets and query tokens.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn body_summary(payload: &serde_json::Value) -> String {
    let raw = match payload {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let single_line = raw.replace(['\n', '\r'], " ");
    single_line.chars().take(200).collect()
}

fn http_response(status: u16, reason: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        reason,
        body.len(),
        body
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn request_with(
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        query: Option<&str>,
    ) -> Result<WebRequest, ParseError> {
        let query_part = query.map(|q| format!("?{q}")).unwrap_or_default();
        let mut head = format!("{method} {path}{query_part} HTTP/1.1\r\nHost: localhost\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        parse_request(head.as_bytes())
    }

    #[test]
    fn test_parse_valid_post() {
        let req = request_with(
            "POST",
            "/wake/pr-review",
            &[("Content-Length", "12"), ("Authorization", "Bearer tok")],
            None,
        )
        .unwrap();
        assert_eq!(req.target, "pr-review");
        assert_eq!(req.content_length, Some(12));
        assert_eq!(req.auth_header.as_deref(), Some("Bearer tok"));
    }

    #[test]
    fn test_parse_rejects_wrong_method_and_path() {
        assert_eq!(
            request_with("GET", "/wake/x", &[("Content-Length", "0")], None).unwrap_err(),
            (405, "Method Not Allowed")
        );
        assert_eq!(
            request_with("POST", "/other/x", &[("Content-Length", "0")], None).unwrap_err(),
            (404, "Not Found")
        );
        assert_eq!(
            request_with("POST", "/wake/", &[("Content-Length", "0")], None).unwrap_err(),
            (404, "Not Found")
        );
    }

    #[test]
    fn test_parse_requires_length_and_rejects_chunked() {
        assert_eq!(
            request_with("POST", "/wake/x", &[], None).unwrap_err(),
            (411, "Length Required")
        );
        assert_eq!(
            request_with(
                "POST",
                "/wake/x",
                &[("Transfer-Encoding", "chunked"), ("Content-Length", "3")],
                None
            )
            .unwrap_err(),
            (400, "Chunked Encoding Not Supported")
        );
    }

    #[test]
    fn test_authorized_transports() {
        let mut req = request_with(
            "POST",
            "/wake/x",
            &[("Content-Length", "0"), ("Authorization", "Bearer secret")],
            None,
        )
        .unwrap();
        assert!(authorized(&req, "secret"));
        assert!(!authorized(&req, "other"));

        req.auth_header = None;
        req.explicit_token_header = Some("secret".to_string());
        assert!(authorized(&req, "secret"));

        req.explicit_token_header = None;
        assert!(!authorized(&req, "secret"));

        // The query string is not a token transport — URLs leak verbatim
        // into proxies and access logs.
        let query_req = request_with(
            "POST",
            "/wake/x",
            &[("Content-Length", "0")],
            Some("token=secret"),
        )
        .unwrap();
        assert!(!authorized(&query_req, "secret"));
    }

    #[test]
    fn test_effective_token_ignores_empty_and_whitespace() {
        assert_eq!(effective_token(None), None);
        assert_eq!(effective_token(Some(String::new())), None);
        assert_eq!(effective_token(Some("   ".to_string())), None);
        assert_eq!(
            effective_token(Some(" hush ".to_string())),
            Some("hush".to_string())
        );
    }

    #[test]
    fn test_percent_decode() {
        assert_eq!(percent_decode("pr-review"), "pr-review");
        assert_eq!(percent_decode("my%20sub"), "my sub");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn test_timing_safe_eq() {
        assert!(timing_safe_eq(b"abc", b"abc"));
        assert!(!timing_safe_eq(b"abc", b"abd"));
        assert!(!timing_safe_eq(b"abc", b"abcd"));
    }

    #[tokio::test]
    async fn test_webhook_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
        wake.add_subscription(
            "gh-pr".to_string(),
            "team.completed".to_string(),
            "review the PR".to_string(),
            None,
            Some(0),
            None,
            None,
        )
        .await
        .unwrap();

        let fired = Arc::new(AtomicUsize::new(0));
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let prompts_clone = Arc::clone(&prompts);
        let fired_clone = Arc::clone(&fired);
        let runner: crate::engine::wake::WakeRunner = Arc::new(move |prompt: String, _| {
            fired_clone.fetch_add(1, Ordering::SeqCst);
            prompts_clone.lock().unwrap().push(prompt);
            tokio::spawn(async move { "ok".to_string() })
        });
        wake.set_runner(runner);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, Some("hush".to_string()), Arc::clone(&wake)));

        // Authorized POST fires the subscription.
        let body = b"{\"action\": \"opened\", \"number\": 7}";
        let mut req = format!(
            "POST /wake/gh-pr HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer hush\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(body);

        let mut sock = TcpStream::connect(addr).await.unwrap();
        sock.write_all(&req).await.unwrap();
        let response = read_response(&mut sock).await;
        assert!(response.starts_with("HTTP/1.1 202"), "got: {response}");
        assert!(response.contains("\"triggered\":true"));

        for _ in 0..100 {
            if fired.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(fired.load(Ordering::SeqCst), 1);
        assert!(prompts.lock().unwrap()[0].contains("\"number\": 7"));

        // Wrong token → 401.
        let bad = b"POST /wake/gh-pr HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer nope\r\nContent-Length: 2\r\n\r\n{}";
        let mut sock2 = TcpStream::connect(addr).await.unwrap();
        sock2.write_all(bad).await.unwrap();
        let response2 = read_response(&mut sock2).await;
        assert!(response2.starts_with("HTTP/1.1 401"), "got: {response2}");

        // Query-string tokens are not a transport → 401 even with the right
        // secret in the URL.
        let via_query =
            b"POST /wake/gh-pr?token=hush HTTP/1.1\r\nHost: t\r\nContent-Length: 2\r\n\r\n{}";
        let mut sock3 = TcpStream::connect(addr).await.unwrap();
        sock3.write_all(via_query).await.unwrap();
        let response3 = read_response(&mut sock3).await;
        assert!(response3.starts_with("HTTP/1.1 401"), "got: {response3}");
    }

    #[tokio::test]
    async fn test_webhook_without_token_fails_closed_403() {
        let dir = tempfile::tempdir().unwrap();
        let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, None, Arc::clone(&wake)));

        let req = b"POST /wake/whatever HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer guess\r\nContent-Length: 2\r\n\r\n{}";
        let mut sock = TcpStream::connect(addr).await.unwrap();
        sock.write_all(req).await.unwrap();
        let response = read_response(&mut sock).await;
        assert!(response.starts_with("HTTP/1.1 403"), "got: {response}");
        assert!(response.contains("webhook token not configured"));
    }

    #[tokio::test]
    async fn test_webhook_empty_token_behaves_like_unset() {
        let dir = tempfile::tempdir().unwrap();
        let wake = Arc::new(WakeManager::new_with_path(dir.path().join("wake.json")));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // A set-but-empty token must not become a valid empty credential.
        tokio::spawn(serve(listener, Some(String::new()), Arc::clone(&wake)));

        let empty_bearer =
            b"POST /wake/x HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer \r\nContent-Length: 2\r\n\r\n{}";
        let mut sock = TcpStream::connect(addr).await.unwrap();
        sock.write_all(empty_bearer).await.unwrap();
        let response = read_response(&mut sock).await;
        assert!(response.starts_with("HTTP/1.1 403"), "got: {response}");
    }

    /// Read until the server closes the connection (Connection: close).
    async fn read_response(sock: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            assert!(tokio::time::Instant::now() < deadline, "no response");
            match tokio::time::timeout(Duration::from_secs(2), sock.read(&mut chunk)).await {
                Ok(Ok(0)) | Err(_) => break,
                Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
                Ok(Err(_)) => break,
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }
}
