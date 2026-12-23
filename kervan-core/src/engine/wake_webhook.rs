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
//! `KERVAN_WAKE_WEBHOOK_TOKEN` set and the request presents the same
//! token. The token is read from the environment only — it is never stored
//! in config files.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use super::wake::{WakeEvent, WakeManager};

/// Environment variable carrying the webhook bearer token.
pub const WEBHOOK_TOKEN_ENV: &str = "KERVAN_WAKE_WEBHOOK_TOKEN";
/// Maximum accepted request body (larger payloads are rejected with 413).
pub const MAX_WEBHOOK_BODY_BYTES: usize = 256 * 1024;
const MAX_HEAD_BYTES: usize = 16 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_CONNS: usize = 64;

/// `None` stays `None`; a set-but-empty or whitespace token is treated as
/// unset so a misconfigured environment cannot mint an empty credential.
fn effective_token(token: Option<String>) -> Option<String> {
    token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Bind the webhook listener and serve forever.
pub async fn start_webhook_listener(
    addr: SocketAddr,
    token: Option<String>,
    wake: Arc<WakeManager>,
) -> std::io::Result<()> {
    let token = effective_token(token);
    let listener = TcpListener::bind(addr).await?;
    if token.is_some() {
        crate::log_lifecycle!(info, "Wake: webhook listener on {}", listener.local_addr()?);
    } else {
        crate::log_lifecycle!(
            warn,
            "Wake: webhook listener on {} but {} is not set — every request will be rejected",
            listener.local_addr()?,
            WEBHOOK_TOKEN_ENV
        );
    }
    serve(listener, token, wake).await;
    Ok(())
}

/// Serve webhook requests on an already-bound listener.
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
                crate::log_lifecycle!(warn, "Wake: webhook accept failed: {error}");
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

    let request = match parse_request(&head[..head_len]) {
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
        crate::log_lifecycle!(warn, "Wake: webhook auth rejected from {peer}");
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
    tokio::time::timeout(READ_TIMEOUT, read_head_inner(stream))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "head timeout"))?
}

async fn read_head_inner(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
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

/// RFC 7230 `tchar`: token characters valid in a header field name.
fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn parse_request(head: &[u8]) -> Result<WebRequest, ParseError> {
    let head_str = std::str::from_utf8(head).map_err(|_| (400u16, "Bad Request"))?;
    let mut lines = head_str.split("\r\n");
    let request_line = lines.next().ok_or((400, "Bad Request"))?;
    if request_line.starts_with(char::is_whitespace) {
        return Err((400, "Bad Request"));
    }
    // RFC 7230 request-line: exactly SP-separated tokens. A tab, a doubled
    // space, or trailing whitespace must fail closed rather than be silently
    // normalized (#1306): a front parser may split the line differently.
    let parts: Vec<&str> = request_line.split(' ').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty()) {
        return Err((400, "Bad Request"));
    }
    let (method, target_with_query, version) = (parts[0], parts[1], parts[2]);
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err((400, "Bad Request"));
    }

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
    for line in lines {
        // Headers end at the first blank line; anything after it is body.
        if line.is_empty() {
            break;
        }
        // Obs-fold and header lines without a colon are malformed (or a
        // parser-differential vector with front proxies that unfold them).
        if line.starts_with([' ', '\t']) || !line.contains(':') {
            return Err((400, "Bad Request"));
        }
        let (name, value) = line.split_once(':').ok_or((400, "Bad Request"))?;
        // Validate the raw field name as 1*tchar before any normalization:
        // trimming/lowercasing first would silently repair invalid names
        // (space before the colon, VT/NBSP prefixes, empty names) that a
        // front proxy may interpret differently.
        if name.is_empty() || !name.bytes().all(is_tchar) {
            return Err((400, "Bad Request"));
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "authorization" => {
                if auth_header.is_some() {
                    return Err((400, "Bad Request"));
                }
                auth_header = Some(value.to_string());
            }
            "x-kervan-token" => {
                if explicit_token_header.is_some() {
                    return Err((400, "Bad Request"));
                }
                explicit_token_header = Some(value.to_string());
            }
            "content-length" => {
                // RFC 7230: Content-Length is 1*DIGIT. Conflicting duplicates
                // are a request-smuggling vector and must fail closed.
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                    return Err((400, "Bad Request"));
                }
                let parsed = value
                    .parse::<usize>()
                    .map_err(|_| (400u16, "Bad Request"))?;
                if let Some(existing) = content_length {
                    if existing != parsed {
                        return Err((400, "Bad Request"));
                    }
                }
                content_length = Some(parsed);
            }
            // Only Content-Length framed bodies are supported; any
            // Transfer-Encoding combined with Content-Length is a smuggling
            // shape (RFC 7230 §3.3.3) and must fail closed.
            "transfer-encoding" => return Err((400, "Chunked Encoding Not Supported")),
            _ => {}
        }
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
    let bearer = request
        .auth_header
        .as_deref()
        .and_then(|value| {
            const SCHEME: &str = "Bearer ";
            value
                .get(..SCHEME.len())
                .filter(|scheme| scheme.eq_ignore_ascii_case(SCHEME))
                .map(|_| value[SCHEME.len()..].trim())
        })
        .filter(|token| !token.is_empty());
    [
        bearer,
        request
            .explicit_token_header
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty()),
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
#[path = "wake_webhook_tests.rs"]
mod tests;
