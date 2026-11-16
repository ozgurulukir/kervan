//! Transport seam for the guarded redirect loop: one validated hop's reply
//! flattened into [`HopResponse`], plus the production reqwest transport
//! that streams the body under a hard byte cap.

use super::{guarded_client, GuardedTarget};
use std::future::Future;
use std::time::Duration;

/// One validated hop's response, flattened from the reqwest reply so the
/// redirect loop in [`super`] never depends on transport internals.
#[derive(Debug)]
pub struct HopResponse {
    pub status: u16,
    /// `Location` header value for redirect responses.
    pub location: Option<String>,
    pub content_type: String,
    pub final_url: String,
    pub body: Vec<u8>,
}

/// Transport for one guarded hop. The production transport speaks reqwest;
/// tests inject canned hops so the redirect re-validation logic is testable
/// hermetically (the guard forbids loopback mock servers, so the real
/// transport cannot be exercised from tests).
pub trait HopTransport {
    fn fetch(
        &self,
        target: &GuardedTarget,
    ) -> impl Future<Output = Result<HopResponse, String>> + Send;
}

/// Production transport: builds a client pinned to the target's validated
/// addresses and performs a single GET.
pub struct HttpTransport {
    pub timeout: Duration,
    /// Hard byte cap for the response body. Enforced while streaming, so a
    /// small compressed payload cannot expand on the wire past the cap
    /// before it is consulted (#408).
    pub max_bytes: usize,
}

impl HopTransport for HttpTransport {
    fn fetch(
        &self,
        target: &GuardedTarget,
    ) -> impl Future<Output = Result<HopResponse, String>> + Send {
        let client = guarded_client(target, self.timeout);
        let url = target.url.clone();
        let max_bytes = self.max_bytes;
        async move {
            let client = client?;
            let resp = client
                .get(url)
                .send()
                .await
                .map_err(|e| format!("HTTP request failed: {}", e))?;
            let status = resp.status().as_u16();
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let content_type = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("unknown")
                .to_string();
            let final_url = resp.url().to_string();
            // Redirect bodies are never used by the loop — skip reading them
            // so a large 302 body is not buffered into memory at all.
            let body = if (300..400).contains(&status) {
                Vec::new()
            } else {
                stream_body(resp, max_bytes).await?
            };
            Ok(HopResponse {
                status,
                location,
                content_type,
                final_url,
                body,
            })
        }
    }
}

/// Buffer a non-redirect body under the byte cap: chunks are appended
/// incrementally and the loop aborts the moment the cap would be exceeded,
/// so the memory high-water mark is the cap, not the whole response. An
/// up-front `Content-Length` check bails before reading anything at all.
async fn stream_body(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    if content_length_over(resp.content_length(), max_bytes) {
        return Err(format!(
            "response too large: {} bytes declared (max {})",
            resp.content_length().unwrap_or_default(),
            max_bytes
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("failed to read body: {}", e))?
    {
        push_chunk(&mut buf, &chunk, max_bytes)?;
    }
    Ok(buf)
}

/// True when a declared `Content-Length` already exceeds the cap (absent
/// header → no early bail; the streaming cap still applies).
pub(crate) fn content_length_over(declared: Option<u64>, max_bytes: usize) -> bool {
    declared.is_some_and(|len| len > max_bytes as u64)
}

/// Append `chunk` to `buf` under the running `max_bytes` cap: the chunk that
/// crosses the cap is not appended and an error is returned immediately.
pub(crate) fn push_chunk(buf: &mut Vec<u8>, chunk: &[u8], max_bytes: usize) -> Result<(), String> {
    if buf.len() + chunk.len() > max_bytes {
        return Err(format!(
            "response too large: at least {} bytes (max {})",
            buf.len() + chunk.len(),
            max_bytes
        ));
    }
    buf.extend_from_slice(chunk);
    Ok(())
}
