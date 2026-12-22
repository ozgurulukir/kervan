//! Anthropic SSE stream parser: turns the byte stream into protocol
//! events, tolerating split UTF-8 sequences and oversized frames. Both LF
//! and CRLF event framing are accepted, and a complete final event without a
//! trailing separator is flushed at EOF.

use bytes::Bytes;
use futures::stream::Stream;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::super::error_scrub::scrub_error_body;
use super::super::protocol::{ApiError, ApiStreamEvent};
use crate::mesh::wire_scrubber::WireScrubber;

/// Hard cap on a single SSE frame buffer. A provider that never emits a frame
/// separator must not grow this without bound (#525).
const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

// --- SSE Stream wrapper ---

/// An async stream that parses SSE events from a reqwest response body.
pub struct SseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    /// Configured-secret scrubber for mid-stream provider error frames
    /// (#1250): an HTTP-200 `error` object must not carry a configured
    /// exact secret into `ApiError`/IPC verbatim.
    scrubber: WireScrubber,
    buffer: String,
    /// Holds incomplete UTF-8 bytes from the previous chunk boundary.
    pending_bytes: Vec<u8>,
    /// Set once the byte stream reached EOF, so the flushed tail is emitted once.
    eof_reached: bool,
}

impl SseStream {
    /// Crate-visible so engine tests can ingest a captured SSE sequence
    /// without a live connection (e.g. the usage accounting test, #640).
    pub(crate) fn new(
        byte_stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    ) -> Self {
        Self {
            inner: Box::pin(byte_stream),
            scrubber: WireScrubber::default(),
            buffer: String::new(),
            pending_bytes: Vec::new(),
            eof_reached: false,
        }
    }

    /// Install the daemon's configured scrubber (see `AnthropicClient`).
    pub(crate) fn with_scrubber(mut self, scrubber: WireScrubber) -> Self {
        self.scrubber = scrubber;
        self
    }
}

impl Stream for SseStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        loop {
            // Try to extract a complete SSE event from the buffer
            if let Some(event) = parse_next_sse_event(&mut this.buffer, &this.scrubber) {
                return Poll::Ready(Some(event));
            }
            if this.eof_reached {
                // The trailing block was already flushed on the EOF poll.
                return Poll::Ready(None);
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
                    // Stream ended: a final event may be complete but lack its
                    // trailing separator. Flush it once; the flag above stops
                    // any later poll from re-reading the byte stream.
                    this.eof_reached = true;
                    let leftover = std::mem::take(&mut this.buffer);
                    return Poll::Ready(flush_trailing_event(&leftover, &this.scrubber));
                }
                Poll::Pending => {
                    return Poll::Pending;
                }
            }
        }
    }
}

/// Earliest SSE separator: `(block_len, separator_len)`. Consumers must remove
/// the exact length found — LF framing is 2 bytes, CRLF framing is 4 — or a
/// CRLF stream stalls with the stray `\r` stuck at the head of the buffer.
fn find_event_separator(buffer: &str) -> Option<(usize, usize)> {
    let lf = buffer.find("\n\n").map(|pos| (pos, 2));
    let crlf = buffer.find("\r\n\r\n").map(|pos| (pos, 4));
    match (lf, crlf) {
        (Some(l), Some(c)) => Some(if l.0 <= c.0 { l } else { c }),
        (Some(l), None) => Some(l),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    }
}

/// Parse the next complete SSE event from the buffer.
/// Returns None if no complete event is available yet.
pub(super) fn parse_next_sse_event(
    buffer: &mut String,
    scrubber: &WireScrubber,
) -> Option<Result<ApiStreamEvent, ApiError>> {
    let (event_end, separator_len) = find_event_separator(buffer)?;
    let event_block = buffer[..event_end].to_string();
    *buffer = buffer[event_end + separator_len..].to_string();
    parse_event_block(&event_block, scrubber)
}

/// Parse one already-delimited event block. Shared by the normal separator
/// path and the EOF flush so both swallow `[DONE]` and event-type lines and
/// surface provider error objects identically.
fn parse_event_block(
    event_block: &str,
    scrubber: &WireScrubber,
) -> Option<Result<ApiStreamEvent, ApiError>> {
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
            // Scrub the whole "code: message" text (#1250) so neither field
            // can carry a configured exact secret into `ApiError`.
            let message = scrub_error_body(scrubber, &format!("{}: {}", code, message));
            return Some(Err(ApiError::BadRequest { message }));
        }
    }

    // Parse the JSON data into an ApiStreamEvent
    match serde_json::from_str::<ApiStreamEvent>(data) {
        Ok(event) => Some(Ok(event)),
        Err(e) => Some(Err(ApiError::ParseError(format!(
            "Failed to parse SSE event JSON: {} (data: {})",
            e,
            scrub_error_body(scrubber, data)
        )))),
    }
}

/// Flush the leftover block when the byte stream ends. A data line cut
/// mid-JSON is a fragment and is dropped; complete JSON — including provider
/// errors — is parsed identically to separator-delimited events. `[DONE]` and
/// blocks without a data line are swallowed by `parse_event_block`.
fn flush_trailing_event(
    leftover: &str,
    scrubber: &WireScrubber,
) -> Option<Result<ApiStreamEvent, ApiError>> {
    // Only a data line cut mid-JSON is a fragment: drop it instead of
    // surfacing a bogus parse error. Complete JSON — including provider error
    // objects — goes through the shared parser so EOF errors surface exactly
    // as they do for separator-delimited events.
    let data = leftover
        .lines()
        .filter_map(|line| line.trim().strip_prefix("data:"))
        .map(str::trim)
        .next_back()?;
    if serde_json::from_str::<serde_json::Value>(data).is_err() {
        return None;
    }
    parse_event_block(leftover, scrubber)
}
