// Length-Prefixed Wire Framing and Logical Multiplexing (Plan 23A)
//
// Invariant: Multiplexed async TCP streaming. Frames are length-delimited with a 4-byte
// header, 2-byte stream identifier, and 1-byte frame opcode to support independent
// logical channels (Heartbeat, Event Bus, Agent Mailbox, Meta Tools, CAS Deliverable
// Transfer, Abort Signaling, Federated Search) on a single socket. Every stream constant
// below carries live traffic; a stream without a construct+match loop is removed rather
// than kept reserved.

use bytes::{Buf, BufMut, BytesMut};
use std::io;
use tokio_util::codec::{Decoder, Encoder};

/// Hard ceiling on maximum frame size (16 MB) to prevent OOM DOS attacks.
pub const MAX_FRAME_PAYLOAD_SIZE: usize = 16 * 1024 * 1024;

/// Logical stream identifier for the distributed fleet event bus (Plan 23C).
pub const EVENT_BUS_STREAM_ID: u16 = 0x03;

/// Logical stream identifier for the store-and-forward agent mailbox (Plan 23D,
/// revived by issue #115). Carries `MailboxEnvelope` frames outbound and
/// `MailboxAck` frames back, so at-least-once senders can retire queued mail.
pub const AGENT_MAILBOX_STREAM_ID: u16 = 0x04;

/// Logical stream identifier for federated meta-tool RPC execution (Plan 23D).
pub const META_TOOL_STREAM_ID: u16 = 0x05;

/// Logical stream identifier for cross-host abort propagation. A caller-local
/// cancellation forwards a `DistributedAbortSignal` frame here so the executing
/// peer's router disarms the in-flight run (see `mesh::router`). Operator
/// consent does NOT use a stream — first-encounter approval flows as
/// `MeshFrameType::ConsentSignal` handshake frames on the pre-transport channel.
pub const ABORT_SIGNAL_STREAM_ID: u16 = 0x07;

/// Logical stream identifier for federated omni-search scatter-gather (Plan 23E).
pub const FEDERATED_SEARCH_STREAM_ID: u16 = 0x08;

/// Logical stream identifier for content-addressed (CAS) deliverable transfer
/// (Plan 23E). A receiver requests an artifact by URN + expected SHA-256 and
/// the sender streams 44 KiB chunks over this stream; the receiver replies with
/// a final hash ack. Authorization rides the mesh trust/consent model.
pub const CAS_STREAM_ID: u16 = 0x06;

/// Maximum propagation hops allowed before dropping a broadcast envelope (anti-echo).
pub const MAX_HOPS: u8 = 3;

/// Opcode identifying the payload type of a mesh wire frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MeshFrameType {
    Handshake = 0x01,
    Ping = 0x02,
    Pong = 0x03,
    EventBroadcast = 0x04,
    MetaToolRpc = 0x06,
    ConsentSignal = 0x08,
    Error = 0x09,
    SubscriptionFilter = 0x0A,
    EventSyncRequest = 0x0B,
    EventSyncResponse = 0x0C,
    /// Store-and-forward envelope on Stream 0x04 (agent mailbox).
    MailboxEnvelope = 0x0D,
    /// Delivery acknowledgment for a mailbox envelope on Stream 0x04.
    MailboxAck = 0x0E,
    FederatedSearchRequest = 0x0F,
    FederatedSearchResponse = 0x10,
    AbortSignal = 0x11,
    /// CAS deliverable transfer: receiver → sender artifact fetch request (Stream 0x06).
    CasFetchRequest = 0x12,
    /// CAS deliverable transfer: sender → receiver streaming chunk (Stream 0x06).
    CasChunk = 0x13,
    /// CAS deliverable transfer: receiver → sender final hash acknowledgment (Stream 0x06).
    CasAck = 0x14,
}

impl MeshFrameType {
    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            0x01 => Some(Self::Handshake),
            0x02 => Some(Self::Ping),
            0x03 => Some(Self::Pong),
            0x04 => Some(Self::EventBroadcast),
            0x06 => Some(Self::MetaToolRpc),
            0x08 => Some(Self::ConsentSignal),
            0x09 => Some(Self::Error),
            0x0A => Some(Self::SubscriptionFilter),
            0x0B => Some(Self::EventSyncRequest),
            0x0C => Some(Self::EventSyncResponse),
            0x0D => Some(Self::MailboxEnvelope),
            0x0E => Some(Self::MailboxAck),
            0x0F => Some(Self::FederatedSearchRequest),
            0x10 => Some(Self::FederatedSearchResponse),
            0x11 => Some(Self::AbortSignal),
            0x12 => Some(Self::CasFetchRequest),
            0x13 => Some(Self::CasChunk),
            0x14 => Some(Self::CasAck),
            _ => None,
        }
    }
}

/// A discrete logical packet transmitted over the encrypted mesh connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshFrame {
    pub stream_id: u16,
    pub frame_type: MeshFrameType,
    pub payload: Vec<u8>,
}

impl MeshFrame {
    pub fn new(stream_id: u16, frame_type: MeshFrameType, payload: Vec<u8>) -> Self {
        Self {
            stream_id,
            frame_type,
            payload,
        }
    }

    pub fn ping(stream_id: u16) -> Self {
        Self::new(stream_id, MeshFrameType::Ping, Vec::new())
    }

    pub fn pong(stream_id: u16) -> Self {
        Self::new(stream_id, MeshFrameType::Pong, Vec::new())
    }
}

/// Tokios `LengthDelimitedCodec` compatible framing codec for `MeshFrame`.
#[derive(Default)]
pub struct MeshFrameCodec;

impl Decoder for MeshFrameCodec {
    type Item = MeshFrame;
    type Error = io::Error;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        // Minimum header: 4 (length) + 2 (stream_id) + 1 (type) = 7 bytes
        if src.len() < 7 {
            return Ok(None);
        }

        // Peek length (first 4 bytes BE)
        let total_len = u32::from_be_bytes([src[0], src[1], src[2], src[3]]) as usize;
        if total_len > MAX_FRAME_PAYLOAD_SIZE + 3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Mesh frame size ({total_len} B) exceeds maximum ceiling"),
            ));
        }

        // The length prefix counts the 2-byte stream_id + 1-byte opcode header
        // it precedes; anything below 3 cannot carry them (issue #411).
        if total_len < 3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Mesh frame length prefix ({total_len} B) is too small to carry the 3-byte stream/type header"
                ),
            ));
        }

        // Full frame required: 4 bytes length header + total_len bytes
        if src.len() < 4 + total_len {
            src.reserve(4 + total_len - src.len());
            return Ok(None);
        }

        // Advance 4 bytes length
        src.advance(4);

        let stream_id = src.get_u16();
        let type_byte = src.get_u8();
        let frame_type = MeshFrameType::from_u8(type_byte).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unknown mesh frame opcode: 0x{type_byte:02x}"),
            )
        })?;

        // Defence in depth: the `total_len < 3` gate makes this unreachable for
        // hostile input, but underflow must never panic (release aborts).
        let payload_len = total_len.checked_sub(3).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Mesh frame length prefix ({total_len} B) underflows the payload size"),
            )
        })?;
        let payload = src.split_to(payload_len).to_vec();

        Ok(Some(MeshFrame {
            stream_id,
            frame_type,
            payload,
        }))
    }
}

impl Encoder<MeshFrame> for MeshFrameCodec {
    type Error = io::Error;

    fn encode(&mut self, item: MeshFrame, dst: &mut BytesMut) -> Result<(), Self::Error> {
        if item.payload.len() > MAX_FRAME_PAYLOAD_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Payload exceeds maximum frame size limit",
            ));
        }

        let total_len = 3 + item.payload.len(); // 2 bytes stream_id + 1 byte type + payload
        dst.reserve(4 + total_len);
        dst.put_u32(total_len as u32);
        dst.put_u16(item.stream_id);
        dst.put_u8(item.frame_type as u8);
        dst.put_slice(&item.payload);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_frame_encode_decode_roundtrip() {
        let mut codec = MeshFrameCodec;
        let mut buf = BytesMut::new();

        let original = MeshFrame {
            stream_id: 42,
            frame_type: MeshFrameType::MetaToolRpc,
            payload: b"call-id:bash:run".to_vec(),
        };

        codec.encode(original.clone(), &mut buf).expect("Encode");
        let decoded = codec.decode(&mut buf).expect("Decode").expect("Some frame");

        assert_eq!(decoded, original);
        assert!(buf.is_empty());
    }

    #[test]
    fn test_partial_frame_waits_for_data() {
        let mut codec = MeshFrameCodec;
        let mut buf = BytesMut::new();

        let original = MeshFrame::ping(1);
        codec.encode(original.clone(), &mut buf).expect("Encode");

        // Split buffer to simulate fragmented TCP packets
        let mut part1 = buf.split_to(3);
        assert_eq!(codec.decode(&mut part1).unwrap(), None);

        part1.unsplit(buf);
        let decoded = codec.decode(&mut part1).unwrap().unwrap();
        assert_eq!(decoded, original);
    }

    // Regression tests for issue #411: a pre-auth frame with a length prefix
    // below 3 underflowed `total_len - 3` and aborted the daemon (release).

    /// Feed raw bytes to the codec and assert the decode outcome.
    fn decode_raw(bytes: &[u8]) -> io::Result<Option<MeshFrame>> {
        let mut codec = MeshFrameCodec;
        let mut buf = BytesMut::from(bytes);
        codec.decode(&mut buf)
    }

    /// Build a raw wire frame: 4-byte BE length prefix + stream_id + opcode.
    fn raw_frame(total_len: u32, opcode: u8) -> Vec<u8> {
        let mut bytes = total_len.to_be_bytes().to_vec();
        bytes.extend_from_slice(&[0, 0, opcode]);
        bytes
    }

    #[test]
    fn test_length_prefix_below_header_size_returns_err_not_panic() {
        // Issue #411 PoC: total_len=1, stream_id=0, opcode=Handshake.
        let poc = raw_frame(1, 0x01);
        let err = decode_raw(&poc).expect_err("underflowing length prefix must be rejected");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn test_zero_and_two_byte_length_prefixes_return_err() {
        for total_len in [0u32, 2] {
            let err = decode_raw(&raw_frame(total_len, 0x01))
                .expect_err("short length prefix must be rejected");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn test_minimal_legitimate_frame_still_decodes() {
        // Smallest legitimate frame: empty-payload Ping, total_len = 3.
        let decoded = decode_raw(&raw_frame(3, MeshFrameType::Ping as u8))
            .expect("minimal frame must decode")
            .expect("Some frame");
        assert_eq!(decoded, MeshFrame::ping(0));
    }
}
