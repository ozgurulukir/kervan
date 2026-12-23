//! Minimal SSE event parser for MCP HTTP transports.
//!
//! Distinct from `api/client.rs`'s stream parser on purpose: the LLM
//! streaming path type-maps `data:` payloads and can ignore `event:` names,
//! while MCP's legacy HTTP+SSE transport routes on them (`endpoint`
//! announces the POST URL) and joins multi-line `data:` fields per the SSE
//! wire format. Keeping this separate leaves the model-streaming path
//! untouched. The UTF-8 chunk recovery helper is shared with the API clients
//! via `crate::api::sse_framing`, while the caps and CRLF normalization here
//! remain MCP-specific.

use crate::api::sse_framing::decode_utf8_chunk;

/// One server-sent event: the `event:` name (if any) and the joined `data:`
/// payload.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Hard buffer ceilings for the SSE parser (#459 finding 5): a hostile or
/// faulty server could previously grow both buffers without bound (an
/// undecodable first byte never drained; an event with no blank line grew
/// the text buffer forever) at quadratic re-normalization cost.
pub(crate) const SSE_MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;
/// An undecodable prefix past this size means the stream is not SSE text:
/// drop it instead of hoarding bytes that can never decode.
const SSE_MAX_PENDING_BYTES: usize = 8 * 1024;
/// Byte-stream to event-stream collector. Feed raw network chunks (which may
/// split UTF-8 sequences and events at arbitrary points); pop complete
/// events. `feed` clamps both buffers to the ceilings above.
#[derive(Default)]
pub(crate) struct SseParser {
    /// Raw bytes not yet decodable (a chunk split a UTF-8 sequence).
    pending_bytes: Vec<u8>,
    /// Decoded text not yet forming a complete event (no blank line yet).
    buffer: String,
    /// Byte offset in `buffer` already scanned for `\n\n`, keeping multi-chunk
    /// event framing linear instead of rescanning from byte 0 on every chunk.
    scan_pos: usize,
    /// Set when an event exceeds `SSE_MAX_EVENT_BYTES`. A poisoned parser
    /// discards all further input: the reply that event carried is gone, so
    /// callers must fail the in-flight request instead of waiting for a
    /// response that can never arrive (#565).
    poisoned: bool,
}

fn push_normalized(buf: &mut String, scan_pos: &mut usize, text: &str) {
    if buf.ends_with('\r') && text.starts_with('\n') {
        buf.pop();
        // Removing the trailing `\r` shifts the boundary where the next
        // `\n` lands; step `scan_pos` back so a split `\r\n\r\n` still matches.
        *scan_pos = (*scan_pos).min(buf.len());
    }
    if text.contains("\r\n") {
        buf.push_str(&text.replace("\r\n", "\n"));
    } else {
        buf.push_str(text);
    }
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        if self.poisoned {
            return;
        }
        let buffer = &mut self.buffer;
        let scan_pos = &mut self.scan_pos;
        decode_utf8_chunk(
            &mut self.pending_bytes,
            chunk,
            SSE_MAX_PENDING_BYTES,
            |text| push_normalized(buffer, scan_pos, text),
        );
        if self.buffer.len() > SSE_MAX_EVENT_BYTES {
            // Poison instead of silently dropping the event (#565): its reply
            // is gone, so the in-flight request must be failed right away.
            self.poisoned = true;
            self.buffer.clear();
            self.pending_bytes.clear();
            self.scan_pos = 0;
        }
    }

    /// Pop the next complete event, if the fed text contains one.
    pub fn next_event(&mut self) -> Option<SseEvent> {
        if self.poisoned {
            self.buffer.clear();
            self.scan_pos = 0;
            return None;
        }
        self.scan_pos = self.scan_pos.min(self.buffer.len());
        // Rewind by 1 byte only when the previous byte was ASCII `\n`, so a
        // `\n\n` delimiter split across chunks still matches without slicing
        // inside a multi-byte UTF-8 sequence.
        let start = if self.scan_pos > 0 && self.buffer.as_bytes()[self.scan_pos - 1] == b'\n' {
            self.scan_pos - 1
        } else {
            self.scan_pos
        };
        let Some(rel) = self.buffer[start..].find("\n\n") else {
            self.scan_pos = self.buffer.len();
            return None;
        };
        let sep = start + rel;
        let event = parse_event_block(&self.buffer[..sep + 2]);
        self.buffer.drain(..sep + 2);
        self.scan_pos = 0;
        event
    }

    /// Whether an oversized event poisoned this stream (#565). Callers must
    /// fail pending requests rather than wait for a reply that cannot arrive.
    pub(crate) fn is_poisoned(&self) -> bool {
        self.poisoned
    }
}

/// Parse one blank-line-delimited event block. `event:` sets the name (last
/// one wins, per spec), multiple `data:` lines join with `\n`; comment
/// (`:`), `id:`, and `retry:` lines are ignored.
fn parse_event_block(block: &str) -> Option<SseEvent> {
    let mut event: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();
    for line in block.lines() {
        if let Some(rest) = line.strip_prefix(':') {
            let _ = rest; // comment
            continue;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => event = Some(value.to_string()),
            "data" => data_lines.push(value.to_string()),
            _ => {}
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    Some(SseEvent {
        event,
        data: data_lines.join("\n"),
    })
}

#[cfg(test)]
#[path = "sse_tests.rs"]
mod tests;
