use super::*;

fn collect(parser: &mut SseParser) -> Vec<SseEvent> {
    std::iter::from_fn(|| parser.next_event()).collect()
}

#[test]
fn single_event_with_name_and_data() {
    let mut p = SseParser::new();
    p.feed(b"event: endpoint\ndata: /message?sid=1\n\n");
    let events = collect(&mut p);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event.as_deref(), Some("endpoint"));
    assert_eq!(events[0].data, "/message?sid=1");
}

#[test]
fn event_name_optional() {
    let mut p = SseParser::new();
    p.feed(b"data: {\"jsonrpc\":\"2.0\"}\n\n");
    let events = collect(&mut p);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, None);
    assert_eq!(events[0].data, "{\"jsonrpc\":\"2.0\"}");
}

#[test]
fn multiline_data_joins_with_newline() {
    let mut p = SseParser::new();
    p.feed(b"data: line1\ndata: line2\n\n");
    let events = collect(&mut p);
    assert_eq!(events[0].data, "line1\nline2");
}

#[test]
fn chunk_boundaries_and_crlf() {
    let mut p = SseParser::new();
    // Split mid-field, use CRLF line endings throughout.
    p.feed(b"event: messa");
    p.feed(b"ge\r\ndata: hel");
    p.feed(b"lo\r\n\r");
    p.feed(b"\n");
    let events = collect(&mut p);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event.as_deref(), Some("message"));
    assert_eq!(events[0].data, "hello");
}

#[test]
fn incomplete_utf8_sequence_is_buffered() {
    let mut p = SseParser::new();
    // "é" in UTF-8 is [0xC3, 0xA9] — split the sequence across feeds.
    p.feed(b"data: \xc3");
    assert!(p.next_event().is_none());
    p.feed(b"\xa9\n\n");
    let events = collect(&mut p);
    assert_eq!(events[0].data, "é");
}

#[test]
fn comments_and_other_fields_ignored() {
    let mut p = SseParser::new();
    p.feed(b": keep-alive comment\nid: 42\nretry: 100\ndata: x\n\n");
    let events = collect(&mut p);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "x");
}

#[test]
fn invalid_utf8_byte_does_not_drop_valid_tail() {
    let mut p = SseParser::new();
    let mut chunk = vec![0xFF];
    chunk.extend_from_slice(b"data: ok\n\n");
    p.feed(&chunk);
    let events = collect(&mut p);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "ok");
}

#[test]
fn incomplete_event_not_emitted() {
    let mut p = SseParser::new();
    p.feed(b"data: partial\n");
    assert!(p.next_event().is_none());
    p.feed(b"\ndata: more\n\n");
    let events = collect(&mut p);
    // The blank line terminates event 1 (data "partial"); "more" is
    // event 2.
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].data, "partial");
    assert_eq!(events[1].data, "more");
}

#[test]
fn incremental_scan_handles_multibyte_and_split_delimiters() {
    let mut p = SseParser::new();
    p.feed("data: merhaba dünya".as_bytes());
    assert!(p.next_event().is_none());
    p.feed(b"\r");
    assert!(p.next_event().is_none());
    p.feed(b"\n\r");
    assert!(p.next_event().is_none());
    p.feed(b"\n");
    let events = collect(&mut p);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "merhaba dünya");

    p.feed(b"data: one\n");
    assert!(p.next_event().is_none());
    p.feed(b"\ndata: two\n\n");
    let events = collect(&mut p);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].data, "one");
    assert_eq!(events[1].data, "two");
}

mod cap_tests {
    use super::*;

    /// #459 finding 5: an undecodable prefix cannot grow the pending buffer
    /// without bound — past SSE_MAX_PENDING_BYTES it is dropped.
    #[test]
    fn pending_bytes_are_capped() {
        let mut p = SseParser::new();
        let junk = vec![0xFFu8; SSE_MAX_PENDING_BYTES * 4];
        p.feed(&junk);
        assert!(
            p.pending_bytes.len() <= SSE_MAX_PENDING_BYTES,
            "pending buffer must be clamped, got {}",
            p.pending_bytes.len()
        );
    }

    /// #459 finding 5: an event with no blank line cannot grow the text
    /// buffer without bound.
    #[test]
    fn text_buffer_is_capped() {
        let mut p = SseParser::new();
        let line = format!("data: {}\n", "x".repeat(1024));
        for _ in 0..(SSE_MAX_EVENT_BYTES / 1024) + 16 {
            p.feed(line.as_bytes());
        }
        assert!(
            p.buffer.len() <= SSE_MAX_EVENT_BYTES + 4096,
            "text buffer must be clamped, got {}",
            p.buffer.len()
        );
    }

    /// #565: an oversized event poisons the stream instead of being silently
    /// cleared, so callers can fail the in-flight request immediately.
    #[test]
    fn overflow_poisons_parser() {
        let mut p = SseParser::new();
        assert!(!p.is_poisoned());
        let line = format!("data: {}\n", "x".repeat(1024));
        for _ in 0..(SSE_MAX_EVENT_BYTES / 1024) + 16 {
            p.feed(line.as_bytes());
        }
        assert!(p.is_poisoned());
        assert!(p.next_event().is_none());
        p.feed(b"data: {\"jsonrpc\":\"2.0\"}\n\n");
        assert!(p.next_event().is_none());
    }
}
