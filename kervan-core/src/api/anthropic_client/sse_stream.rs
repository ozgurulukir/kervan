//! Anthropic SSE stream parser: turns the byte stream into protocol
//! events, tolerating split UTF-8 sequences and oversized frames.

use bytes::Bytes;
use futures::stream::Stream;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::super::protocol::{ApiError, ApiStreamEvent};

/// Hard cap on a single SSE frame buffer. A provider that never emits a frame
/// separator must not grow this without bound (#525).
const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

// --- SSE Stream wrapper ---

/// An async stream that parses SSE events from a reqwest response body.
pub struct SseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    /// Holds incomplete UTF-8 bytes from the previous chunk boundary.
    pending_bytes: Vec<u8>,
}

impl SseStream {
    /// Crate-visible so engine tests can ingest a captured SSE sequence
    /// without a live connection (e.g. the usage accounting test, #640).
    pub(crate) fn new(
        byte_stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    ) -> Self {
        Self {
            inner: Box::pin(byte_stream),
            buffer: String::new(),
            pending_bytes: Vec::new(),
        }
    }
}

impl Stream for SseStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        loop {
            // Try to extract a complete SSE event from the buffer
            if let Some(event) = parse_next_sse_event(&mut this.buffer) {
                return Poll::Ready(Some(event));
            }

            // Need more data from the byte stream
            match Pin::new(&mut this.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    // Prepend any pending incomplete bytes from the previous chunk
                    let mut bytes = std::mem::take(&mut this.pending_bytes);
                    bytes.extend_from_slice(&chunk);

                    // Try to decode as UTF-8; handle incomplete sequences at the end
                    match std::str::from_utf8(&bytes) {
                        Ok(text) => {
                            this.buffer.push_str(text);
                        }
                        Err(e) => {
                            let valid_up_to = e.valid_up_to();
                            if valid_up_to > 0 {
                                // Push the valid portion safely
                                if let Ok(valid_text) = std::str::from_utf8(&bytes[..valid_up_to]) {
                                    this.buffer.push_str(valid_text);
                                }
                            }
                            // Check if this is an incomplete sequence at the end (recoverable)
                            // vs a genuinely invalid byte in the middle (unrecoverable)
                            if e.error_len().is_none() {
                                // Incomplete sequence at end — save remaining bytes for next chunk
                                this.pending_bytes = bytes[valid_up_to..].to_vec();
                            } else {
                                // Genuinely invalid UTF-8 byte — skip the bad byte and continue
                                let bad_len = e.error_len().unwrap();
                                this.pending_bytes = bytes[valid_up_to + bad_len..].to_vec();
                            }
                        }
                    }
                    if this.buffer.len() > MAX_SSE_FRAME_BYTES {
                        this.buffer.clear();
                        this.pending_bytes.clear();
                        return Poll::Ready(Some(Err(ApiError::ParseError(format!(
                            "SSE frame buffer exceeded {} bytes",
                            MAX_SSE_FRAME_BYTES
                        )))));
                    }
                    // Loop back to try parsing again with new data
                }
                Poll::Ready(Some(Err(e))) => {
                    // Include the full error chain — reqwest's Display often hides the root cause
                    // (e.g., "error decoding response body" masks the actual hyper/h2 issue)
                    let mut msg = e.to_string();
                    let mut source: &dyn std::error::Error = &e;
                    while let Some(cause) = source.source() {
                        msg.push_str(&format!(" → {}", cause));
                        source = cause;
                    }
                    // Add diagnostic hint for common third-party gateway issues
                    if msg.contains("decoding") || msg.contains("h2") || msg.contains("protocol") {
                        msg.push_str("\n  hint: if using a third-party gateway, try setting KERVAN_HTTP1_ONLY=1");
                    }
                    return Poll::Ready(Some(Err(ApiError::NetworkError(msg))));
                }
                Poll::Ready(None) => {
                    // Stream ended
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    return Poll::Pending;
                }
            }
        }
    }
}

/// Parse the next complete SSE event from the buffer.
/// Returns None if no complete event is available yet.
pub(super) fn parse_next_sse_event(
    buffer: &mut String,
) -> Option<Result<ApiStreamEvent, ApiError>> {
    // SSE events are separated by double newlines
    let event_end = buffer.find("\n\n")?;
    let event_block = buffer[..event_end].to_string();
    // Remove the consumed event + the double newline separator
    *buffer = buffer[event_end + 2..].to_string();

    let mut data_line: Option<&str> = None;

    for line in event_block.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("event:") {
            // We skip event type lines; we rely on the "type" field in the JSON data
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let rest = rest.trim();
            data_line = Some(rest);
        }
    }

    let data = data_line?;

    // Handle the [DONE] sentinel
    if data == "[DONE]" {
        return None;
    }

    // Check if the JSON is an API error response (e.g. from third-party providers
    // that return {"error":{"code":"...","message":"..."}} instead of a standard
    // Anthropic SSE event). These arrive as SSE data lines but lack the "type" field.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
        if let Some(error_obj) = value.get("error") {
            let code = error_obj
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let message = error_obj
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown API error");
            return Some(Err(ApiError::BadRequest {
                message: format!("{}: {}", code, message),
            }));
        }
    }

    // Parse the JSON data into an ApiStreamEvent
    match serde_json::from_str::<ApiStreamEvent>(data) {
        Ok(event) => Some(Ok(event)),
        Err(e) => Some(Err(ApiError::ParseError(format!(
            "Failed to parse SSE event JSON: {} (data: {})",
            e, data
        )))),
    }
}
