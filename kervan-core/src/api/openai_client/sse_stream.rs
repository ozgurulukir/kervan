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
use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::super::protocol::{ApiError, ApiStreamEvent};
use super::super::sse_framing::{
    data_line_values, decode_utf8_chunk, find_sse_separator, flush_pending_bytes, join_data_lines,
    MAX_PENDING_BYTES, MAX_SSE_FRAME_BYTES,
};
use super::normalize::{emit_normalized, NormalizedEvent, Normalizer};
use crate::mesh::wire_scrubber::WireScrubber;

/// SSE stream that translates OpenAI chat completion chunks to ApiStreamEvent.
/// Byte framing lives here; chunk semantics live in
/// `normalize::Normalizer`, whose normalized events are mapped to
/// `ApiStreamEvent` by `normalize::emit_normalized` at this boundary.
pub struct OpenAiSseStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    normalizer: Normalizer,
    finished: bool,
    pending_events: VecDeque<Result<ApiStreamEvent, ApiError>>,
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
            pending_events: VecDeque::new(),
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
    /// (#1253). Multi-line `data:` fields are joined with `\n` exactly as
    /// the separator path does, except that a payload cut mid-JSON is
    /// dropped instead of surfacing a parse error — the Anthropic parser's
    /// fragment rule (#1196). `[DONE]` is the one non-JSON payload that is
    /// complete by definition, so it goes through the translator like any
    /// delimited chunk.
    fn flush_trailing_data(&mut self) -> Vec<Result<ApiStreamEvent, ApiError>> {
        let leftover = std::mem::take(&mut self.buffer);
        let mut out = Vec::new();
        for payload in block_payloads(&leftover, true) {
            out.extend(self.translate_chunk(&payload));
        }
        out
    }
}

/// Payloads to translate for one SSE block (#1303): the joined `data:`
/// payload first; when it is not valid JSON (two complete events batched
/// into one block), fall back to translating each `data:` line on its own.
/// On the framed (separator-terminated) path every line is complete by
/// definition, so all lines translate — an invalid line surfaces as a
/// `ParseError` from the translator while its valid siblings still deliver
/// (the Anthropic framed fallback does the same, #1313 NIT-2). At EOF the
/// #1196 fragment rule applies instead: a *single* unparseable payload is
/// a fragment cut mid-JSON and stays dropped, valid lines translate only
/// when at least two are complete, and invalid lines stay dropped (a cut
/// fragment must not surface as an error).
fn block_payloads(block: &str, at_eof: bool) -> Vec<String> {
    let Some(joined) = join_data_lines(block) else {
        return Vec::new();
    };
    if joined == "[DONE]" || serde_json::from_str::<Value>(&joined).is_ok() {
        return vec![joined];
    }
    let lines = data_line_values(block);
    if !at_eof {
        return lines;
    }
    let valid: Vec<String> = lines
        .into_iter()
        .filter(|line| line == "[DONE]" || serde_json::from_str::<Value>(line).is_ok())
        .collect();
    if valid.len() < 2 {
        return Vec::new();
    }
    valid
}

impl Stream for OpenAiSseStream {
    type Item = Result<ApiStreamEvent, ApiError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        // Drain queued events even after `[DONE]` set `finished`: parallel
        // tool calls park their remaining ContentBlockStop events here, and
        // returning None early drops every tool call after the first
        // (issue #437).
        if this.finished && this.pending_events.is_empty() {
            return Poll::Ready(None);
        }

        loop {
            if let Some(event) = this.parse_next_sse() {
                return Poll::Ready(Some(event));
            }

            // Bind first so the borrow of `this.inner` ends before the arms
            // need to borrow the rest of `this`.
            let next = Pin::new(&mut this.inner).poll_next(cx);
            match next {
                Poll::Ready(Some(Ok(chunk))) => {
                    // Carry incomplete UTF-8 across chunk boundaries instead
                    // of lossy-decoding each chunk independently (issue #437).
                    decode_utf8_chunk(&mut this.pending_bytes, &chunk, MAX_PENDING_BYTES, |text| {
                        this.buffer.push_str(text)
                    });
                    if this.buffer.len() > MAX_SSE_FRAME_BYTES {
                        this.buffer.clear();
                        this.pending_bytes.clear();
                        this.finished = true;
                        return Poll::Ready(Some(Err(ApiError::SseFrameOverflow(format!(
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
                    if !this.finished {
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
                        flush_pending_bytes(&mut this.pending_bytes, &mut this.buffer);
                        let flushed = this.flush_trailing_data();
                        this.pending_events.extend(flushed);
                        if !this.finished {
                            let mut closing = this.normalizer.close_open_blocks();
                            if this.normalizer.finish_reason_seen {
                                closing.push(NormalizedEvent::MessageStop);
                            }
                            this.finished = true;
                            this.pending_events
                                .extend(closing.into_iter().map(emit_normalized));
                        }
                    }
                    if this.pending_events.is_empty() {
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
        if let Some(event) = self.pending_events.pop_front() {
            return Some(event);
        }

        // SSE frames may be separated by `\n\n`, `\r\n\r\n` or `\r\r`.
        loop {
            let (end, sep_len) = find_sse_separator(&self.buffer)?;
            // Clone the block so `translate_chunk` can borrow `self`
            // mutably while payloads are extracted from it (#1303).
            let block = self.buffer[..end].to_string();
            self.buffer.drain(..end + sep_len);

            // Joined payload first; fall back to per-line translation when
            // the joined payload is not one JSON document (#1303). Every
            // translated event is queued; the first is returned now.
            for payload in block_payloads(&block, false) {
                let translated = self.translate_chunk(&payload);
                self.pending_events.extend(translated);
            }
            if let Some(first) = self.pending_events.pop_front() {
                return Some(first);
            }
            // Payloads that translated to nothing (e.g. `[DONE]` alone):
            // keep scanning for the next complete block. A finished stream
            // must still surface queued events above before ending.
            if self.finished {
                return None;
            }
        }
    }
}
