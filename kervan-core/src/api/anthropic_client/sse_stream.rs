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
use super::super::sse_framing::{
    data_line_values, decode_utf8_chunk, find_sse_separator, flush_pending_bytes, join_data_lines,
    MAX_PENDING_BYTES, MAX_SSE_FRAME_BYTES,
};
use crate::mesh::wire_scrubber::WireScrubber;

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
    /// Results already translated from a per-line fallback block (#1303),
    /// drained one per poll before more parsing happens.
    pending_results: std::collections::VecDeque<Result<ApiStreamEvent, ApiError>>,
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
            pending_results: std::collections::VecDeque::new(),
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
            // Queued per-line fallback results (#1303) drain first.
            if let Some(event) = this.pending_results.pop_front() {
                return Poll::Ready(Some(event));
            }
            // Try to extract a complete SSE event from the buffer
            let mut events = parse_next_sse_events(&mut this.buffer, &this.scrubber).into_iter();
            if let Some(event) = events.next() {
                this.pending_results.extend(events);
                return Poll::Ready(Some(event));
            }
            if this.eof_reached {
                // The trailing block was already flushed on the EOF poll.
                return Poll::Ready(None);
            }

            // Need more data from the byte stream
            match Pin::new(&mut this.inner).poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    decode_utf8_chunk(&mut this.pending_bytes, &chunk, MAX_PENDING_BYTES, |text| {
                        this.buffer.push_str(text)
                    });
                    if this.buffer.len() > MAX_SSE_FRAME_BYTES {
                        this.buffer.clear();
                        this.pending_bytes.clear();
                        return Poll::Ready(Some(Err(ApiError::SseFrameOverflow(format!(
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
                    // trailing separator. Flush any split character first, then
                    // the trailing block once; the flag stops any later poll.
                    this.eof_reached = true;
                    flush_pending_bytes(&mut this.pending_bytes, &mut this.buffer);
                    let leftover = std::mem::take(&mut this.buffer);
                    this.pending_results
                        .extend(flush_trailing_event(&leftover, &this.scrubber));
                    return Poll::Ready(this.pending_results.pop_front());
                }
                Poll::Pending => {
                    return Poll::Pending;
                }
            }
        }
    }
}

/// Parse the next complete SSE block from the buffer, returning every
/// per-line fallback (#1303) can yield several events from one block, and
/// the stream must not drop the tail.
pub(super) fn parse_next_sse_events(
    buffer: &mut String,
    scrubber: &WireScrubber,
) -> Vec<Result<ApiStreamEvent, ApiError>> {
    let Some((event_end, separator_len)) = find_sse_separator(buffer) else {
        return Vec::new();
    };
    let results = parse_event_block(&buffer[..event_end], scrubber);
    buffer.drain(..event_end + separator_len);
    results
}

/// Parse one already-delimited event block. Shared by the normal separator
/// path and the EOF flush so both swallow `[DONE]` and event-type lines and
/// surface provider error objects identically.
///
/// The joined payload is tried first (a JSON document legitimately split
/// across `data:` lines, #1285). When it does not parse as one document, a
/// block carrying several complete events falls back to translating each
/// `data:` line separately (#1303) so one event's parse failure cannot
/// discard its siblings. Returns every result that needs emitting, in
/// order; `[DONE]` lines contribute none.
fn parse_event_block(
    event_block: &str,
    scrubber: &WireScrubber,
) -> Vec<Result<ApiStreamEvent, ApiError>> {
    let Some(data) = join_data_lines(event_block) else {
        return Vec::new();
    };
    if data == "[DONE]" || serde_json::from_str::<serde_json::Value>(&data).is_ok() {
        return parse_data(&data, scrubber).into_iter().collect();
    }
    let mut results = Vec::new();
    for line in data_line_values(event_block) {
        results.extend(parse_data(&line, scrubber));
    }
    results
}

fn parse_data(data: &str, scrubber: &WireScrubber) -> Option<Result<ApiStreamEvent, ApiError>> {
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

    // Parse the JSON data into an ApiStreamEvent. Keep the error payload-free
    // (mirroring OpenAI's normalizer) so malformed SSE lines cannot leak raw
    // tokens into warnings or logs.
    match serde_json::from_str::<ApiStreamEvent>(data) {
        Ok(event) => Some(Ok(event)),
        Err(e) => Some(Err(ApiError::ParseError(format!(
            "Failed to parse SSE event JSON: {}",
            e
        )))),
    }
}

/// Flush the leftover block when the byte stream ends. A data line cut
/// mid-JSON is a fragment and is dropped; complete JSON — including provider
/// errors — is parsed identically to separator-delimited events. `[DONE]` and
/// blocks without a data line are swallowed by `parse_data`.
fn flush_trailing_event(
    leftover: &str,
    scrubber: &WireScrubber,
) -> Vec<Result<ApiStreamEvent, ApiError>> {
    let Some(data) = join_data_lines(leftover) else {
        return Vec::new();
    };
    if data == "[DONE]" || serde_json::from_str::<serde_json::Value>(&data).is_ok() {
        return parse_data(&data, scrubber).into_iter().collect();
    }
    // Joined payload is not one document: translate each complete line
    // separately (#1303) — but only when at least two lines are complete
    // documents. A lone fragment cut mid-JSON stays dropped (the #1196
    // fragment rule); a single complete line would equal the joined
    // payload and have parsed above.
    let complete: Vec<String> = data_line_values(leftover)
        .into_iter()
        .filter(|line| line == "[DONE]" || serde_json::from_str::<serde_json::Value>(line).is_ok())
        .collect();
    if complete.len() < 2 {
        return Vec::new();
    }
    let mut results = Vec::new();
    for line in &complete {
        results.extend(parse_data(line, scrubber));
    }
    results
}
