//! Unbuffered pre-auth frame I/O for the Noise XX handshake.
//!
//! Handshake callers must not leave unconsumed post-handshake Noise frames
//! trapped inside a `Framed` read buffer before handing the `TcpStream` to
//! `MeshStreamRouter`.

use super::framing::{MeshFrame, MeshFrameCodec, MeshFrameType, PRE_AUTH_FRAME_CEILING};
use bytes::BytesMut;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::codec::{Decoder, Encoder};

/// Read one pre-auth `MeshFrame` without buffering past its frame boundary.
pub(super) async fn read_exact_pre_auth_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<Option<MeshFrame>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let total_len = u32::from_be_bytes(len_buf) as usize;
    let max_frame_len = PRE_AUTH_FRAME_CEILING + 3;
    if total_len > max_frame_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Mesh frame size ({total_len} B) exceeds ceiling of {max_frame_len} B"),
        ));
    }
    if total_len < 3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Mesh frame length prefix ({total_len} B) is too small to carry the 3-byte stream/type header"
            ),
        ));
    }
    let mut buf = BytesMut::with_capacity(4 + total_len);
    buf.extend_from_slice(&len_buf);
    buf.resize(4 + total_len, 0);
    reader.read_exact(&mut buf[4..]).await?;
    MeshFrameCodec::pre_auth().decode(&mut buf)
}

/// Encode and write one pre-auth frame on stream 0 directly to `writer` and flush it.
pub(super) async fn write_pre_auth_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame_type: MeshFrameType,
    payload: Vec<u8>,
) -> io::Result<()> {
    let mut buf = BytesMut::new();
    MeshFrameCodec::pre_auth().encode(MeshFrame::new(0, frame_type, payload), &mut buf)?;
    writer.write_all(&buf).await?;
    writer.flush().await
}
