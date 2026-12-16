//! Bounded NDJSON frame reading for the local IPC transport.
//!
//! The daemon reads one JSON-RPC message per newline-terminated line. Without
//! a cap, a peer (even a benign one with a runaway writer) streaming bytes
//! with no newline grows the daemon heap until OOM. [`read_bounded_line`]
//! accumulates bytes with a hard cap and fails with [`IpcError::FrameTooLarge`]
//! — without growing the allocation further — once the cap is exceeded. The
//! caller then drops the connection: the frame was never fully read, so the
//! request id is unknowable and no JSON-RPC error response can name it.

use super::server::IpcError;
use tokio::io::AsyncBufReadExt;

/// Maximum accepted NDJSON frame size: 64 MiB.
///
/// Sizing rationale: the largest legitimate payloads are `submitMessage`
/// prompts with inlined context, base64 image/document attachments, and large
/// tool-result round-trips; the mesh codec already guards at 16 MiB, and
/// file/doc gates live in the 10–32 MiB range, so 64 MiB gives generous
/// headroom for single-line JSON (base64 expands payloads ~4/3x) while staying
/// three orders of magnitude below heap-exhaustion territory.
/// Shared with the TypeScript client `MAX_FRAME_BYTES`; pinned together by
/// `kervan-core/tests/ipc_frame_cap_parity.rs` (#1190).
pub const MAX_NDJSON_LINE_BYTES: usize = 64 * 1024 * 1024;

/// Read one newline-terminated line with a hard byte cap.
///
/// Returns the line WITHOUT the trailing `'\n'`. Behaviour at the edges:
/// - Clean EOF before any byte → [`IpcError::ConnectionClosed`].
/// - EOF with a partial (unterminated) line → `Ok(partial)`; the caller's
///   JSON decode fails, mirroring the previous unbounded `read_line`.
/// - Cap exceeded → [`IpcError::FrameTooLarge`], with the byte before the cap
///   left unconsumed; the connection is expected to be dropped.
pub async fn read_bounded_line<R>(reader: &mut R, max_bytes: usize) -> Result<String, IpcError>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Err(IpcError::ConnectionClosed);
            }
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            // The cap applies to the terminator case too: a chunk may deliver
            // the newline of an already-oversized frame in one poll.
            if buf.len() + nl > max_bytes {
                return Err(IpcError::FrameTooLarge);
            }
            buf.extend_from_slice(&available[..nl]);
            reader.consume(nl + 1);
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
        // Cap check BEFORE extending, so the accumulation never grows past the
        // limit (plus the one chunk the reader already holds).
        if buf.len() + available.len() > max_bytes {
            return Err(IpcError::FrameTooLarge);
        }
        buf.extend_from_slice(available);
        let chunk = available.len();
        reader.consume(chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    /// Feed bytes through a duplex pipe, reading them back through the cap.
    /// The writer runs in its own task: duplex writes block once the small
    /// pipe buffer fills, so an in-task write-then-read of a payload larger
    /// than the buffer would deadlock.
    async fn bounded_read(payload: &[u8], max_bytes: usize) -> Result<String, IpcError> {
        let (mut writer, reader) = tokio::io::duplex(64);
        let payload = payload.to_vec();
        let writer_task = tokio::spawn(async move {
            // Write failures are fine here: on FrameTooLarge the reader stops
            // consuming early and the write half errors with BrokenPipe.
            let _ = writer.write_all(&payload).await;
            let _ = writer.flush().await;
            let _ = writer.shutdown().await;
        });
        let mut buf_reader = tokio::io::BufReader::new(reader);
        let result = read_bounded_line(&mut buf_reader, max_bytes).await;
        writer_task.abort();
        result
    }

    #[tokio::test]
    async fn reads_line_within_cap_without_newline_in_result() {
        let line = bounded_read(b"{\"jsonrpc\":\"2.0\"}\n", 1024)
            .await
            .unwrap();
        assert_eq!(line, "{\"jsonrpc\":\"2.0\"}");
    }

    #[tokio::test]
    async fn reads_multiple_lines_sequentially() {
        let (mut writer, reader) = tokio::io::duplex(64);
        writer.write_all(b"first\nsecond\n").await.unwrap();
        writer.shutdown().await.unwrap();
        let mut reader = tokio::io::BufReader::new(reader);
        assert_eq!(read_bounded_line(&mut reader, 1024).await.unwrap(), "first");
        assert_eq!(
            read_bounded_line(&mut reader, 1024).await.unwrap(),
            "second"
        );
    }

    #[tokio::test]
    async fn oversized_frame_without_newline_fails_with_frame_too_large() {
        // Far past the cap, no newline: the reader must bail out at the cap
        // instead of buffering the whole stream.
        let payload = vec![b'x'; 8_192];
        let err = bounded_read(&payload, 1_024).await.unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge));
    }

    #[tokio::test]
    async fn terminated_oversized_frame_still_fails_with_frame_too_large() {
        // Even a newline-terminated frame is rejected once its size passes the
        // cap: the accumulation errors at the limit instead of buffering the
        // whole frame and failing JSON decode afterwards.
        let mut payload = vec![b'x'; 2_048];
        payload.push(b'\n');
        let err = bounded_read(&payload, 1_024).await.unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge));
    }

    #[tokio::test]
    async fn frame_at_exactly_the_cap_is_accepted() {
        let payload = vec![b'y'; 1_024];
        let line = bounded_read(&payload, 1_024).await.unwrap();
        assert_eq!(line.len(), 1_024);
    }

    #[tokio::test]
    async fn clean_eof_before_any_byte_reports_connection_closed() {
        let err = bounded_read(b"", 1_024).await.unwrap_err();
        assert!(matches!(err, IpcError::ConnectionClosed));
    }

    #[tokio::test]
    async fn newline_inside_oversized_chunk_is_still_capped() {
        // One oversized chunk whose newline appears only near its end: the cap
        // must apply even though the terminator was found in the same poll
        // (`BufReader` over a `Cursor` hands back the whole payload at once).
        let mut payload = vec![b'x'; 1_024];
        payload.extend(std::iter::repeat_n(b'y', 1_500));
        payload.push(b'\n');
        let mut reader = tokio::io::BufReader::new(std::io::Cursor::new(payload));
        let err = read_bounded_line(&mut reader, 1_024).await.unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge));
    }

    #[tokio::test]
    async fn eof_with_partial_line_returns_the_partial_text() {
        let line = bounded_read(b"partial line without terminator", 1_024)
            .await
            .unwrap();
        assert_eq!(line, "partial line without terminator");
    }
}
