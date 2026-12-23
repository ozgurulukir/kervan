//! Shared SSE byte-framing helpers for the API stream parsers.
//!
//! Both `anthropic_client::sse_stream` and `openai_client::sse_stream` consume
//! raw `Bytes` chunks from reqwest and need the same separator scanning,
//! UTF-8 recovery, and multi-line `data:` assembly. MCP's legacy HTTP+SSE
//! parser (`crate::mcp::sse`) keeps its own caps and CRLF normalization; it
//! shares only the UTF-8 recovery helper where clean.

/// Hard cap on a single SSE frame buffer. A provider that never emits a frame
/// separator must not grow this without bound (#525, #437).
pub(crate) const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Cap on undecodable bytes carried across chunk boundaries. Even with
/// invalid-sequence skipping, a hostile stream must not grow `pending_bytes`
/// without bound (#1285).
pub(crate) const MAX_PENDING_BYTES: usize = 8 * 1024;

/// Earliest SSE frame separator: `(block_len, separator_len)`. Consumers must
/// remove the exact length found — LF framing is 2 bytes, CRLF framing is 4,
/// CR framing is 2 — or a CRLF stream stalls with a stray `\r` at the head of
/// the buffer.
pub(crate) fn find_sse_separator(buffer: &str) -> Option<(usize, usize)> {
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

/// Decode `chunk` into UTF-8, calling `sink` for each valid span.
///
/// Invalid UTF-8 sequences are skipped so decoding continues over the rest of
/// the chunk instead of parking the valid tail in `pending` (#1285). A
/// trailing incomplete sequence (a multi-byte character split across chunks)
/// is held in `pending` for the next chunk, up to `max_pending_bytes`; past
/// that ceiling it is dropped rather than hoarded forever.
pub(crate) fn decode_utf8_chunk(
    pending: &mut Vec<u8>,
    chunk: &[u8],
    max_pending_bytes: usize,
    mut sink: impl FnMut(&str),
) {
    let mut bytes = std::mem::take(pending);
    bytes.extend_from_slice(chunk);
    let mut rest = bytes.as_slice();
    loop {
        match std::str::from_utf8(rest) {
            Ok(text) => {
                sink(text);
                return;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    if let Ok(text) = std::str::from_utf8(&rest[..valid]) {
                        sink(text);
                    }
                }
                match e.error_len() {
                    Some(bad_len) => rest = &rest[valid + bad_len..],
                    None => {
                        let tail = &rest[valid..];
                        if tail.len() <= max_pending_bytes {
                            *pending = tail.to_vec();
                        }
                        return;
                    }
                }
            }
        }
    }
}

/// Flush an incomplete UTF-8 tail at EOF using replacement characters, so a
/// final character cut by EOF is not silently discarded (#1285).
pub(crate) fn flush_pending_bytes(pending: &mut Vec<u8>, buffer: &mut String) {
    if pending.is_empty() {
        return;
    }
    buffer.push_str(&String::from_utf8_lossy(pending));
    pending.clear();
}

/// Join all non-empty `data:` fields in an SSE block with `\n`, per the SSE
/// wire format. An optional single leading space after `data:` is stripped
/// and each value is trimmed; empty values are skipped. This differs from
/// `mcp::sse::parse_event_block`, which keeps empty `data:` lines and does
/// not trim values. Returns `None` when the block carries no non-empty
/// `data:` line.
pub(crate) fn join_data_lines(block: &str) -> Option<String> {
    let mut data = String::new();
    for line in block.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest).trim();
            if value.is_empty() {
                continue;
            }
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value);
        }
    }
    (!data.is_empty()).then_some(data)
}

/// Collect each non-empty `data:` value in an SSE block, one per line,
/// using the same trimming rules as `join_data_lines`. Used as the
/// per-line fallback when the joined payload does not parse as a single
/// JSON document (#1303): a block carrying two complete events must not
/// lose both to one parse error.
pub(crate) fn data_line_values(block: &str) -> Vec<String> {
    let mut values = Vec::new();
    for line in block.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest).trim();
            if !value.is_empty() {
                values.push(value.to_string());
            }
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(pending: &mut Vec<u8>, chunk: &[u8], cap: usize) -> String {
        let mut out = String::new();
        decode_utf8_chunk(pending, chunk, cap, |text| out.push_str(text));
        out
    }

    #[test]
    fn separator_scanning_picks_earliest_variant() {
        assert_eq!(find_sse_separator("data: a\n\nrest"), Some((7, 2)));
        assert_eq!(find_sse_separator("data: a\r\n\r\nrest"), Some((7, 4)));
        assert_eq!(find_sse_separator("data: a\r\rrest"), Some((7, 2)));
        assert_eq!(find_sse_separator("\r\n\r\n\n\n"), Some((0, 4)));
        assert_eq!(find_sse_separator("data: only"), None);
    }

    #[test]
    fn invalid_byte_does_not_drop_valid_tail_in_same_chunk() {
        let mut pending = Vec::new();
        let chunk = b"\xffdata: {\"type\":\"ping\"}\n\n";
        assert_eq!(
            decode(&mut pending, chunk, MAX_PENDING_BYTES),
            "data: {\"type\":\"ping\"}\n\n"
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn split_multibyte_character_is_reassembled() {
        let mut pending = Vec::new();
        assert_eq!(
            decode(&mut pending, b"data: \xc3", MAX_PENDING_BYTES),
            "data: "
        );
        assert_eq!(pending, b"\xc3");
        assert_eq!(
            decode(&mut pending, b"\xa9\n\n", MAX_PENDING_BYTES),
            "é\n\n"
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn pending_bytes_cap_drops_oversized_incomplete_tail() {
        let mut pending = Vec::new();
        // A 3-byte lead + continuation is an incomplete 4-byte sequence; a
        // cap of 1 byte must drop it instead of growing `pending`.
        assert_eq!(decode(&mut pending, b"\xf0\x9f\x98", 1), "");
        assert!(pending.is_empty());
    }

    #[test]
    fn invalid_byte_stream_never_accumulates_pending() {
        let mut pending = Vec::new();
        let junk = vec![0xFFu8; MAX_PENDING_BYTES * 4];
        assert_eq!(decode(&mut pending, &junk, MAX_PENDING_BYTES), "");
        assert!(pending.is_empty());
        assert_eq!(
            decode(&mut pending, b"data: ok\n\n", MAX_PENDING_BYTES),
            "data: ok\n\n"
        );
    }

    #[test]
    fn flush_pending_bytes_appends_replacement_character() {
        let mut pending = b"\xc3".to_vec();
        let mut buffer = "data: {\"type\":\"ping\",\"x\":\"".to_string();
        flush_pending_bytes(&mut pending, &mut buffer);
        assert_eq!(buffer, "data: {\"type\":\"ping\",\"x\":\"\u{FFFD}");
        assert!(pending.is_empty());
    }

    #[test]
    fn join_data_lines_joins_with_newline() {
        assert_eq!(
            join_data_lines("event: msg\ndata: line1\ndata: line2\n\n"),
            Some("line1\nline2".to_string())
        );
        assert_eq!(join_data_lines("data:\ndata: {}\n"), Some("{}".to_string()));
        assert_eq!(join_data_lines("event: ping\n"), None);
    }

    #[test]
    fn data_line_values_collects_each_payload() {
        assert_eq!(
            data_line_values("data: {\"a\":1}\ndata: {\"b\":2}\n"),
            vec!["{\"a\":1}".to_string(), "{\"b\":2}".to_string()]
        );
        assert!(data_line_values("event: ping\n").is_empty());
        assert!(data_line_values("data:\n").is_empty());
    }
}
