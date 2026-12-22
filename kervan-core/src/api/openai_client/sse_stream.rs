//! OpenAI SSE byte framing: turns the response byte stream into
//! `ApiStreamEvent`s, tolerating split UTF-8 sequences and oversized
//! frames. Chunk semantics live in `super::normalize::Normalizer`,
//! whose normalized events are mapped to `ApiStreamEvent` by
//! `super::normalize::emit_normalized` at this boundary. A complete
//! final event without a trailing separator is flushed at EOF
//! (#1253), mirroring the Anthropic parser.

use bytes::Bytes;
use futures::stream::Stream;
use serde_json::Value;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::super::protocol::{ApiError, ApiStreamEvent};
use super::normalize::{emit_normalized, NormalizedEvent, Normalizer};
use crate::mesh::wire_scrubber::WireScrubber;

/// Hard cap on a single SSE frame buffer. A provider that never emits a frame
/// separator must not grow this without bound (issue #437).
const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// SSE stream that translates OpenAI chat completion chunks to ApiStreamEvent.
/// Byte framing lives here; chunk semantics live in
/// `normalize::Normalizer`, whose normalized events are mapped to
/// `ApiStreamEvent` by `normalize::emit_normalized` at this boundary.
pub struct OpenAiSseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    normalizer: Normalizer,
    finished: bool,
    pending_events: Vec<Result<ApiStreamEvent, ApiError>>,
    /// Incomplete UTF-8 bytes carried across `Bytes` chunk boundaries.
    pending_bytes: Vec<u8>,
}

impl OpenAiSseStream {
    pub(crate) fn new(
        stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
    ) -> Self {
        Self {
            inner: Box::pin(stream),
            buffer: String::new(),
            normalizer: Normalizer::new(),
            finished: false,
            pending_events: Vec::new(),
            pending_bytes: Vec::new(),
        }
    }

    /// Install the daemon's configured scrubber so a mid-stream provider
    /// `error.message` cannot carry an exact secret into `ApiError` (#1250).
    pub(crate) fn with_scrubber(mut self, scrubber: WireScrubber) -> Self {
        self.normalizer.scrubber = scrubber;
        self
    }

    /// Parse one OpenAI SSE chunk: normalize it, then emit boundary
    /// events. The normalizer's terminal flag (`[DONE]` / provider
    /// error) mirrors onto `finished` exactly as the former inline
    /// handlers set it.
    pub(super) fn translate_chunk(&mut self, data: &str) -> Vec<Result<ApiStreamEvent, ApiError>> {
        let events = self.normalizer.normalize_chunk(data);
        if self.normalizer.finished {
            self.finished = true;
        }
        events.into_iter().map(emit_normalized).collect()
    }

    /// Flush the separator-less remainder left in the buffer at EOF
    /// (#1253). Each `data:` line is translated exactly as the
    /// separator path would translate it, except that a line cut
    /// mid-JSON is dropped instead of surfacing a parse error —
    /// the Anthropic parser's fragment rule (#1196). `[DONE]` is
    /// the one non-JSON payload that is complete by definition, so
    /// it goes through the translator like any delimited chunk.
    /// Translation stops once the stream is finished (`[DONE]` or
    /// a provider error), mirroring the delimited path, which
    /// never reads past the terminal chunk.
    fn flush_trailing_data(&mut self) -> Vec<Result<ApiStreamEvent, ApiError>> {
        let leftover = std::mem::take(&mut self.buffer);
        let mut events = Vec::new();
        for line in leftover.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(rest) = line.strip_prefix("data:") else {
                continue;
            };
            let data = rest.strip_prefix(' ').unwrap_or(rest).trim();
            if data.is_empty() {
                continue;
            }
            if data != "[DONE]" && serde_json::from_str::<Value>(data).is_err() {
                continue;
            }
            events.extend(self.translate_chunk(data));
            if self.finished {
                break;
            }
        }
        events
    }
}

impl Stream for OpenAiSseStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Drain queued events even after `[DONE]` set `finished`: parallel
        // tool calls park their remaining ContentBlockStop events here, and
        // returning None early drops every tool call after the first
        // (issue #437).
        if self.finished && self.pending_events.is_empty() {
            return Poll::Ready(None);
        }

        loop {
            if let Some(event) = self.parse_next_sse() {
                return Poll::Ready(Some(event));
            }

            // Bind first so the borrow of `self.inner` ends before the arms
            // need to borrow the rest of `self`.
            let next = Pin::new(&mut self.inner).poll_next(cx);
            match next {
                Poll::Ready(Some(Ok(chunk))) => {
                    // Carry incomplete UTF-8 across chunk boundaries instead
                    // of lossy-decoding each chunk independently (issue #437).
                    let mut bytes = std::mem::take(&mut self.pending_bytes);
                    bytes.extend_from_slice(&chunk);
                    match std::str::from_utf8(&bytes) {
                        Ok(text) => self.buffer.push_str(text),
                        Err(e) => {
                            let valid = e.valid_up_to();
                            if valid > 0 {
                                if let Ok(text) = std::str::from_utf8(&bytes[..valid]) {
                                    self.buffer.push_str(text);
                                }
                            }
                            if let Some(bad_len) = e.error_len() {
                                self.pending_bytes = bytes[valid + bad_len..].to_vec();
                            } else {
                                self.pending_bytes = bytes[valid..].to_vec();
                            }
                        }
                    }
                    if self.buffer.len() > MAX_SSE_FRAME_BYTES {
                        self.buffer.clear();
                        self.pending_bytes.clear();
                        self.finished = true;
                        return Poll::Ready(Some(Err(ApiError::ParseError(format!(
                            "SSE frame buffer exceeded {} bytes",
                            MAX_SSE_FRAME_BYTES
                        )))));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    let mut msg = e.to_string();
                    let mut source: &dyn std::error::Error = &e;
                    while let Some(cause) = source.source() {
                        msg.push_str(&format!(" → {}", cause));
                        source = cause;
                    }
                    if msg.contains("decoding") || msg.contains("h2") || msg.contains("protocol") {
                        msg.push_str("\n  hint: if using a third-party gateway, try setting KERVAN_HTTP1_ONLY=1");
                    }
                    return Poll::Ready(Some(Err(ApiError::NetworkError(msg))));
                }
                Poll::Ready(None) => {
                    if !self.finished {
                        // Upstream EOF (issue #560). First flush a trailing
                        // separator-less event (#1253): a gateway may end
                        // the body right after a final chunk — often the
                        // usage chunk — with no blank line, and that chunk
                        // must reach ingest like any delimited one. Then
                        // close open blocks so buffered deltas are not
                        // lost. A stream that already reported a non-null
                        // `finish_reason` is complete even when the
                        // provider omits `[DONE]`, so synthesize the
                        // terminal stop there. A bare EOF with no finish
                        // reason stays unterminated, which is the signal
                        // the ingest loop uses to retry a truncated
                        // answer. A flushed `[DONE]`/provider error has
                        // already terminated the stream (and closed its
                        // blocks), so the closing synthesis is skipped
                        // when the flush finished it.
                        let flushed = self.flush_trailing_data();
                        self.pending_events.extend(flushed);
                        if !self.finished {
                            let mut closing = self.normalizer.close_open_blocks();
                            if self.normalizer.finish_reason_seen {
                                closing.push(NormalizedEvent::MessageStop);
                            }
                            self.finished = true;
                            self.pending_events
                                .extend(closing.into_iter().map(emit_normalized));
                        }
                    }
                    if self.pending_events.is_empty() {
                        return Poll::Ready(None);
                    }
                    // Otherwise loop back and drain the queued events.
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl OpenAiSseStream {
    fn parse_next_sse(&mut self) -> Option<Result<ApiStreamEvent, ApiError>> {
        // Return pending events first.
        if !self.pending_events.is_empty() {
            return Some(self.pending_events.remove(0));
        }

        // SSE frames may be separated by `\n\n`, `\r\n\r\n` or `\r\r`.
        loop {
            let (end, sep_len) = find_sse_separator(&self.buffer)?;
            let chunk = self.buffer[..end].to_string();
            self.buffer = self.buffer[end + sep_len..].to_string();

            for line in chunk.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with(':') {
                    continue;
                }
                // `data:` with an optional single space, mirroring the
                // Anthropic client (issue #437).
                if let Some(rest) = line.strip_prefix("data:") {
                    let data = rest.strip_prefix(' ').unwrap_or(rest).trim();
                    if data.is_empty() {
                        continue;
                    }

                    let mut translated = self.translate_chunk(data);
                    if !translated.is_empty() {
                        let first = translated.remove(0);
                        // Queue remaining events for subsequent polls.
                        self.pending_events.extend(translated);
                        return Some(first);
                    }
                }
            }
        }
    }
}

/// Locate the earliest SSE frame separator, returning (offset, separator len).
fn find_sse_separator(buffer: &str) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for sep in ["\r\n\r\n", "\n\n", "\r\r"] {
        if let Some(pos) = buffer.find(sep) {
            if best.is_none_or(|(p, _)| pos < p) {
                best = Some((pos, sep.len()));
            }
        }
    }
    best
}
