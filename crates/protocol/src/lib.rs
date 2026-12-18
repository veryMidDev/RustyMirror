//! Shared RustyMirror wire types.
//!
//! Platform-free by rule (`AGENTS.md`): no Windows/Android dependencies.
//! Wire formats are versioned here first, with tests, before either end
//! consumes them.
//!
//! # Wire format (version 1)
//!
//! All integers are little-endian. Every message is framed as
//! `u32 body_len | u8 kind | body[body_len - 1]`, where `body_len` counts
//! the kind byte plus body. `body_len` must be in `1..=MAX_MESSAGE_BYTES`.
//!
//! Client → server kinds:
//! - `0x01 Hello { version: u32, pairing_token: [u8; 16] }`
//! - `0x02 RequestKeyframe { reason: u8 }`
//!
//! Server → client kinds:
//! - `0x81 HelloAck { version: u32, codec: u8 }`
//! - `0x82 Frame` (body layout below)
//! - `0x83 Error { code: u8 }` (VersionMismatch | Protocol | Unauthorized)
//!
//! Frame body:
//! `seq: u64 | has_base: u8 (0|1) | [base_seq: u64] | timestamp_us: u64 |
//!  width: u32 | height: u32 | codec: u8 | rect_count: u32 |
//!  rect_count × { x: u32, y: u32, width: u32, height: u32,
//!                payload_len: u32, payload: [u8; payload_len] }`
//!
//! A frame without `base_seq` is a keyframe: exactly one rect covering
//! the whole resolution. A frame with `base_seq` is a dirty-rect update
//! applied to the previously reconstructed frame whose `seq == base_seq`.

#![forbid(unsafe_code)]

use std::fmt;

/// Wire-format version. Bump on any incompatible header/control change.
pub const PROTOCOL_VERSION: u32 = 1;

/// Hard cap on a single framed message (full-frame lossless PNG of a
/// 2400×1080 RGB frame is ~0.1–1 MB; raw RGB24 is 7.8 MB; 16 MiB leaves
/// room for incompressible frames without allowing unbounded allocs).
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Sanity cap on dirty rects per frame (32×32 tiles of 4K ≈ 8k, merged
/// rects are far fewer).
pub const MAX_RECTS: usize = 4096;

/// Length of the host-printed pairing token carried in `Hello`.
pub const PAIRING_TOKEN_LEN: usize = 16;

/// A frame dimension pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

impl Resolution {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// Codec configuration carried in frame headers and `HelloAck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecConfig {
    /// Lossless dirty-region codec: each rect payload is an 8-bit RGB PNG.
    RegionPngRgb8,
}

impl CodecConfig {
    fn to_wire(self) -> u8 {
        match self {
            CodecConfig::RegionPngRgb8 => 1,
        }
    }

    fn from_wire(v: u8) -> Result<Self, ProtocolError> {
        match v {
            1 => Ok(CodecConfig::RegionPngRgb8),
            _ => Err(ProtocolError::Invalid("unknown codec config")),
        }
    }
}

/// An axis-aligned rectangle in pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// One rectangle's encoded payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RectUpdate {
    pub rect: Rect,
    pub payload: Vec<u8>,
}

/// A keyframe (`base_seq == None`) or dirty-rect update (`base_seq == Some`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Sequence number of the frame produced after applying this message.
    pub seq: u64,
    /// Sequence number this update applies to; `None` marks a keyframe.
    pub base_seq: Option<u64>,
    /// Host capture timestamp in microseconds since the Unix epoch.
    pub timestamp_us: u64,
    /// Frame resolution these coordinates refer to.
    pub resolution: Resolution,
    /// Codec configuration for all rect payloads.
    pub codec: CodecConfig,
    /// Non-empty for updates; keyframes carry one full-frame rect.
    pub rects: Vec<RectUpdate>,
}

impl Frame {
    /// Check structural invariants of a frame.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.resolution.width == 0 || self.resolution.height == 0 {
            return Err(ProtocolError::Invalid("zero resolution"));
        }
        if self.rects.is_empty() {
            return Err(ProtocolError::Invalid("frame has no rects"));
        }
        if self.rects.len() > MAX_RECTS {
            return Err(ProtocolError::Invalid("too many rects"));
        }
        match self.base_seq {
            None => {
                if self.rects.len() != 1 {
                    return Err(ProtocolError::Invalid(
                        "keyframe must contain exactly one rect",
                    ));
                }
                let r = self.rects[0].rect;
                if r.x != 0
                    || r.y != 0
                    || r.width != self.resolution.width
                    || r.height != self.resolution.height
                {
                    return Err(ProtocolError::Invalid(
                        "keyframe rect must cover the full resolution",
                    ));
                }
            }
            Some(_) => {
                // Update frames must carry at least one rect (checked above);
                // `seq == base_seq` would describe a frame applying to itself.
                if self.seq == self.base_seq.unwrap() {
                    return Err(ProtocolError::Invalid("update applies to itself"));
                }
            }
        }
        for ru in &self.rects {
            let r = ru.rect;
            if r.width == 0 || r.height == 0 {
                return Err(ProtocolError::Invalid("zero-sized rect"));
            }
            let x1 =
                r.x.checked_add(r.width)
                    .ok_or(ProtocolError::Invalid("rect x overflow"))?;
            let y1 =
                r.y.checked_add(r.height)
                    .ok_or(ProtocolError::Invalid("rect y overflow"))?;
            if x1 > self.resolution.width || y1 > self.resolution.height {
                return Err(ProtocolError::Invalid("rect outside frame"));
            }
            if ru.payload.is_empty() {
                return Err(ProtocolError::Invalid("empty rect payload"));
            }
        }
        Ok(())
    }
}

/// Why the client asked for a new keyframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyframeReason {
    /// Client just connected / requested a fresh reference.
    Resync = 1,
    /// Update `base_seq` did not match the client's current frame.
    BaseSeqMismatch = 2,
    /// A rect payload failed to decode or violated the expected geometry.
    DecodeError = 3,
}

impl KeyframeReason {
    fn from_wire(v: u8) -> Result<Self, ProtocolError> {
        match v {
            1 => Ok(KeyframeReason::Resync),
            2 => Ok(KeyframeReason::BaseSeqMismatch),
            3 => Ok(KeyframeReason::DecodeError),
            _ => Err(ProtocolError::Invalid("unknown keyframe reason")),
        }
    }
}

/// Server error codes (sent before the server closes the session).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ErrorCode {
    /// Client protocol version differs from the server's.
    VersionMismatch = 1,
    /// The client violated the protocol (bad handshake, etc.).
    Protocol = 2,
    /// The client presented the wrong pairing token.
    Unauthorized = 3,
}

impl ErrorCode {
    fn from_wire(v: u8) -> Result<Self, ProtocolError> {
        match v {
            1 => Ok(ErrorCode::VersionMismatch),
            2 => Ok(ErrorCode::Protocol),
            3 => Ok(ErrorCode::Unauthorized),
            _ => Err(ProtocolError::Invalid("unknown error code")),
        }
    }
}

/// Messages sent from the client to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
    /// First message on the control stream.
    Hello {
        /// Protocol version the client speaks.
        protocol_version: u32,
        /// Pairing token printed by the host (not a long-term secret).
        pairing_token: [u8; PAIRING_TOKEN_LEN],
    },
    /// Ask the host to send a full-frame keyframe next.
    RequestKeyframe {
        /// Why the client needs a keyframe.
        reason: KeyframeReason,
    },
}

/// Messages sent from the host to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerMessage {
    /// Handshake response after a compatible `Hello`.
    HelloAck {
        /// Protocol version both sides agreed on.
        protocol_version: u32,
        /// Codec the host will use for frame payloads.
        codec: CodecConfig,
    },
    /// A keyframe or dirty-rect update.
    Frame(Frame),
    /// Fatal protocol error; the host closes the session afterwards.
    Error {
        /// Machine-readable error code.
        code: ErrorCode,
    },
}

/// Wire decode/validation failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// Declared message length exceeds [`MAX_MESSAGE_BYTES`].
    TooLarge(usize),
    /// Message ended before all declared fields were read.
    Truncated,
    /// Declared body length does not match the buffer.
    BadLength,
    /// Bytes remain after the message payload.
    TrailingBytes,
    /// Unknown message kind byte.
    UnknownKind(u8),
    /// Valid kind byte from the wrong direction.
    WrongDirection(u8),
    /// Semantically invalid field or frame invariant violation.
    Invalid(&'static str),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::TooLarge(n) => write!(f, "message too large: {n} bytes"),
            ProtocolError::Truncated => write!(f, "message truncated"),
            ProtocolError::BadLength => write!(f, "body length prefix mismatch"),
            ProtocolError::TrailingBytes => write!(f, "trailing bytes after message"),
            ProtocolError::UnknownKind(k) => write!(f, "unknown message kind {k:#04x}"),
            ProtocolError::WrongDirection(k) => {
                write!(f, "message kind {k:#04x} is from the wrong direction")
            }
            ProtocolError::Invalid(why) => write!(f, "invalid message: {why}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Length of the framing prefix in bytes.
pub const FRAME_PREFIX_LEN: usize = 4;

/// Validate a `u32` body-length prefix (which counts kind + body).
pub fn validate_length_prefix(len: usize) -> Result<usize, ProtocolError> {
    if len == 0 {
        return Err(ProtocolError::BadLength);
    }
    if len > MAX_MESSAGE_BYTES {
        return Err(ProtocolError::TooLarge(len));
    }
    Ok(len)
}

const KIND_CLIENT_HELLO: u8 = 0x01;
const KIND_CLIENT_REQUEST_KEYFRAME: u8 = 0x02;
const KIND_SERVER_HELLO_ACK: u8 = 0x81;
const KIND_SERVER_FRAME: u8 = 0x82;
const KIND_SERVER_ERROR: u8 = 0x83;

fn put_message(kind: u8, body: &[u8]) -> Vec<u8> {
    let body_len = body.len() + 1;
    let mut out = Vec::with_capacity(FRAME_PREFIX_LEN + body_len);
    out.extend_from_slice(&(body_len as u32).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(body);
    out
}

/// Split a complete framed message into `(kind, body)` and check exact length.
fn split_message(bytes: &[u8]) -> Result<(u8, &[u8]), ProtocolError> {
    if bytes.len() < FRAME_PREFIX_LEN + 1 {
        return Err(ProtocolError::Truncated);
    }
    let declared = u32::from_le_bytes(bytes[..FRAME_PREFIX_LEN].try_into().unwrap()) as usize;
    validate_length_prefix(declared)?;
    let actual = bytes.len() - FRAME_PREFIX_LEN;
    if declared != actual {
        return Err(ProtocolError::BadLength);
    }
    let kind = bytes[FRAME_PREFIX_LEN];
    Ok((kind, &bytes[FRAME_PREFIX_LEN + 1..]))
}

struct Cursor<'a> {
    data: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.data.len() < n {
            return Err(ProtocolError::Truncated);
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, ProtocolError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn finish(self) -> Result<(), ProtocolError> {
        if self.data.is_empty() {
            Ok(())
        } else {
            Err(ProtocolError::TrailingBytes)
        }
    }
}

fn encode_frame_body(frame: &Frame) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&frame.seq.to_le_bytes());
    match frame.base_seq {
        Some(base) => {
            body.push(1);
            body.extend_from_slice(&base.to_le_bytes());
        }
        None => body.push(0),
    }
    body.extend_from_slice(&frame.timestamp_us.to_le_bytes());
    body.extend_from_slice(&frame.resolution.width.to_le_bytes());
    body.extend_from_slice(&frame.resolution.height.to_le_bytes());
    body.push(frame.codec.to_wire());
    body.extend_from_slice(&(frame.rects.len() as u32).to_le_bytes());
    for ru in &frame.rects {
        body.extend_from_slice(&ru.rect.x.to_le_bytes());
        body.extend_from_slice(&ru.rect.y.to_le_bytes());
        body.extend_from_slice(&ru.rect.width.to_le_bytes());
        body.extend_from_slice(&ru.rect.height.to_le_bytes());
        body.extend_from_slice(&(ru.payload.len() as u32).to_le_bytes());
        body.extend_from_slice(&ru.payload);
    }
    body
}

fn decode_frame_body(body: &[u8]) -> Result<Frame, ProtocolError> {
    let mut c = Cursor::new(body);
    let seq = c.u64()?;
    let has_base = c.u8()?;
    let base_seq = match has_base {
        0 => None,
        1 => Some(c.u64()?),
        _ => return Err(ProtocolError::Invalid("bad base_seq flag")),
    };
    let timestamp_us = c.u64()?;
    let width = c.u32()?;
    let height = c.u32()?;
    let codec = CodecConfig::from_wire(c.u8()?)?;
    let rect_count = c.u32()? as usize;
    if rect_count > MAX_RECTS {
        return Err(ProtocolError::Invalid("too many rects"));
    }
    let mut rects = Vec::with_capacity(rect_count.min(1024));
    for _ in 0..rect_count {
        let x = c.u32()?;
        let y = c.u32()?;
        let w = c.u32()?;
        let h = c.u32()?;
        let len = c.u32()? as usize;
        let payload = c.take(len)?.to_vec();
        rects.push(RectUpdate {
            rect: Rect::new(x, y, w, h),
            payload,
        });
    }
    c.finish()?;
    let frame = Frame {
        seq,
        base_seq,
        timestamp_us,
        resolution: Resolution::new(width, height),
        codec,
        rects,
    };
    frame.validate()?;
    Ok(frame)
}

impl ClientMessage {
    /// Encode as a complete length-prefixed wire message.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ClientMessage::Hello {
                protocol_version,
                pairing_token,
            } => {
                let mut body = Vec::with_capacity(4 + PAIRING_TOKEN_LEN);
                body.extend_from_slice(&protocol_version.to_le_bytes());
                body.extend_from_slice(pairing_token);
                put_message(KIND_CLIENT_HELLO, &body)
            }
            ClientMessage::RequestKeyframe { reason } => {
                put_message(KIND_CLIENT_REQUEST_KEYFRAME, &[*reason as u8])
            }
        }
    }

    /// Decode a complete length-prefixed wire message.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let (kind, body) = split_message(bytes)?;
        match kind {
            KIND_CLIENT_HELLO => {
                let mut c = Cursor::new(body);
                let protocol_version = c.u32()?;
                let mut pairing_token = [0u8; PAIRING_TOKEN_LEN];
                pairing_token.copy_from_slice(c.take(PAIRING_TOKEN_LEN)?);
                c.finish()?;
                Ok(ClientMessage::Hello {
                    protocol_version,
                    pairing_token,
                })
            }
            KIND_CLIENT_REQUEST_KEYFRAME => {
                let mut c = Cursor::new(body);
                let reason = KeyframeReason::from_wire(c.u8()?)?;
                c.finish()?;
                Ok(ClientMessage::RequestKeyframe { reason })
            }
            KIND_SERVER_HELLO_ACK | KIND_SERVER_FRAME | KIND_SERVER_ERROR => {
                Err(ProtocolError::WrongDirection(kind))
            }
            _ => Err(ProtocolError::UnknownKind(kind)),
        }
    }
}

impl ServerMessage {
    /// Encode as a complete length-prefixed wire message.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ServerMessage::HelloAck {
                protocol_version,
                codec,
            } => {
                let mut body = Vec::with_capacity(5);
                body.extend_from_slice(&protocol_version.to_le_bytes());
                body.push(codec.to_wire());
                put_message(KIND_SERVER_HELLO_ACK, &body)
            }
            ServerMessage::Frame(frame) => {
                debug_assert_eq!(frame.validate(), Ok(()));
                put_message(KIND_SERVER_FRAME, &encode_frame_body(frame))
            }
            ServerMessage::Error { code } => put_message(KIND_SERVER_ERROR, &[*code as u8]),
        }
    }

    /// Decode a complete length-prefixed wire message.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let (kind, body) = split_message(bytes)?;
        match kind {
            KIND_SERVER_HELLO_ACK => {
                let mut c = Cursor::new(body);
                let protocol_version = c.u32()?;
                let codec = CodecConfig::from_wire(c.u8()?)?;
                c.finish()?;
                Ok(ServerMessage::HelloAck {
                    protocol_version,
                    codec,
                })
            }
            KIND_SERVER_FRAME => Ok(ServerMessage::Frame(decode_frame_body(body)?)),
            KIND_SERVER_ERROR => {
                let mut c = Cursor::new(body);
                let code = ErrorCode::from_wire(c.u8()?)?;
                c.finish()?;
                Ok(ServerMessage::Error { code })
            }
            KIND_CLIENT_HELLO | KIND_CLIENT_REQUEST_KEYFRAME => {
                Err(ProtocolError::WrongDirection(kind))
            }
            _ => Err(ProtocolError::UnknownKind(kind)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyframe(seq: u64) -> Frame {
        Frame {
            seq,
            base_seq: None,
            timestamp_us: 1_764_000_000_000_000,
            resolution: Resolution::new(2400, 1080),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![RectUpdate {
                rect: Rect::new(0, 0, 2400, 1080),
                payload: vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4],
            }],
        }
    }

    fn update(seq: u64, base: u64) -> Frame {
        Frame {
            seq,
            base_seq: Some(base),
            timestamp_us: 1_764_000_000_016_000,
            resolution: Resolution::new(2400, 1080),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![
                RectUpdate {
                    rect: Rect::new(0, 1024, 2400, 32),
                    payload: vec![9; 127],
                },
                RectUpdate {
                    rect: Rect::new(2200, 0, 200, 32),
                    payload: vec![1, 2, 3],
                },
            ],
        }
    }

    #[test]
    fn protocol_version_is_wire_version() {
        assert_eq!(PROTOCOL_VERSION, 1);
    }

    #[test]
    fn client_messages_round_trip() {
        let cases = [
            ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                pairing_token: [7; PAIRING_TOKEN_LEN],
            },
            ClientMessage::RequestKeyframe {
                reason: KeyframeReason::Resync,
            },
            ClientMessage::RequestKeyframe {
                reason: KeyframeReason::BaseSeqMismatch,
            },
            ClientMessage::RequestKeyframe {
                reason: KeyframeReason::DecodeError,
            },
        ];
        for msg in cases {
            let bytes = msg.encode();
            assert_eq!(
                u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize,
                bytes.len() - 4
            );
            assert_eq!(ClientMessage::decode(&bytes), Ok(msg));
        }
    }

    #[test]
    fn server_messages_round_trip() {
        let cases = [
            ServerMessage::HelloAck {
                protocol_version: PROTOCOL_VERSION,
                codec: CodecConfig::RegionPngRgb8,
            },
            ServerMessage::Frame(keyframe(1)),
            ServerMessage::Frame(update(2, 1)),
            ServerMessage::Error {
                code: ErrorCode::VersionMismatch,
            },
            ServerMessage::Error {
                code: ErrorCode::Protocol,
            },
            ServerMessage::Error {
                code: ErrorCode::Unauthorized,
            },
        ];
        for msg in cases {
            let bytes = msg.encode();
            assert_eq!(ServerMessage::decode(&bytes), Ok(msg));
        }
    }

    #[test]
    fn large_payload_round_trip() {
        let mut f = keyframe(7);
        f.rects[0].payload = vec![0xAB; 250_000];
        let bytes = ServerMessage::Frame(f.clone()).encode();
        assert_eq!(ServerMessage::decode(&bytes), Ok(ServerMessage::Frame(f)));
        assert!(bytes.len() < MAX_MESSAGE_BYTES);
    }

    #[test]
    fn rejects_wrong_direction_and_unknown_kinds() {
        let hello = ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
            pairing_token: [7; PAIRING_TOKEN_LEN],
        }
        .encode();
        assert_eq!(
            ServerMessage::decode(&hello),
            Err(ProtocolError::WrongDirection(KIND_CLIENT_HELLO))
        );
        let ack = ServerMessage::HelloAck {
            protocol_version: PROTOCOL_VERSION,
            codec: CodecConfig::RegionPngRgb8,
        }
        .encode();
        assert_eq!(
            ClientMessage::decode(&ack),
            Err(ProtocolError::WrongDirection(KIND_SERVER_HELLO_ACK))
        );
        let mut unknown = hello.clone();
        unknown[4] = 0x7F;
        assert_eq!(
            ClientMessage::decode(&unknown),
            Err(ProtocolError::UnknownKind(0x7F))
        );
    }

    #[test]
    fn rejects_bad_framing() {
        let msg = ClientMessage::Hello {
            protocol_version: 1,
            pairing_token: [7; PAIRING_TOKEN_LEN],
        }
        .encode();
        assert_eq!(ClientMessage::decode(&[]), Err(ProtocolError::Truncated));
        assert_eq!(
            ClientMessage::decode(&msg[..msg.len() - 1]),
            Err(ProtocolError::BadLength)
        );
        let mut trailing = msg.clone();
        trailing.push(0);
        assert_eq!(
            ClientMessage::decode(&trailing),
            Err(ProtocolError::BadLength)
        );
        let mut zero = msg.clone();
        zero[..4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(ClientMessage::decode(&zero), Err(ProtocolError::BadLength));
        let mut huge = msg;
        huge[..4].copy_from_slice(&((MAX_MESSAGE_BYTES + 1) as u32).to_le_bytes());
        assert_eq!(
            ClientMessage::decode(&huge),
            Err(ProtocolError::TooLarge(MAX_MESSAGE_BYTES + 1))
        );
    }

    #[test]
    fn rejects_truncated_hello_token() {
        let mut body = Vec::new();
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&[7u8; PAIRING_TOKEN_LEN - 1]);
        let bytes = put_message(KIND_CLIENT_HELLO, &body);
        assert_eq!(ClientMessage::decode(&bytes), Err(ProtocolError::Truncated));
    }

    #[test]
    fn rejects_trailing_bytes_inside_hello() {
        let mut body = Vec::new();
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&[0u8; PAIRING_TOKEN_LEN]);
        body.push(0);
        let bytes = put_message(KIND_CLIENT_HELLO, &body);
        assert_eq!(
            ClientMessage::decode(&bytes),
            Err(ProtocolError::TrailingBytes)
        );
    }

    #[test]
    fn rejects_malformed_frames() {
        // Keyframe must be full-frame single rect.
        let mut f = keyframe(1);
        f.rects[0].rect.width = 1000;
        assert_eq!(
            f.validate(),
            Err(ProtocolError::Invalid(
                "keyframe rect must cover the full resolution"
            ))
        );
        // Update needs a base seq and non-empty rects.
        let mut f = update(2, 1);
        f.base_seq = None;
        assert!(f.validate().is_err());
        let mut f = update(2, 1);
        f.base_seq = Some(2);
        assert_eq!(
            f.validate(),
            Err(ProtocolError::Invalid("update applies to itself"))
        );
        // Rect bounds / zero sizes / empty payloads.
        let mut f = update(2, 1);
        f.rects[0].rect = Rect::new(2300, 0, 200, 32);
        assert_eq!(
            f.validate(),
            Err(ProtocolError::Invalid("rect outside frame"))
        );
        let mut f = update(2, 1);
        f.rects[0].rect.height = 0;
        assert_eq!(f.validate(), Err(ProtocolError::Invalid("zero-sized rect")));
        let mut f = update(2, 1);
        f.rects[0].payload.clear();
        assert_eq!(
            f.validate(),
            Err(ProtocolError::Invalid("empty rect payload"))
        );
        // Truncated payload in wire bytes.
        let bytes = ServerMessage::Frame(update(2, 1)).encode();
        assert_eq!(
            ServerMessage::decode(&bytes[..bytes.len() - 5]),
            Err(ProtocolError::BadLength)
        );
        // A truncated declared payload inside a correct framing.
        let mut f = update(2, 1);
        let good = ServerMessage::Frame(f.clone()).encode();
        f.rects[0].payload = vec![0; 128];
        let bad = ServerMessage::Frame(f).encode();
        // Splice: keep framing length from `bad` but omit one payload byte.
        let mut spliced = bad[..bad.len() - 1].to_vec();
        let new_len = (spliced.len() - 4) as u32;
        spliced[..4].copy_from_slice(&new_len.to_le_bytes());
        assert_eq!(
            ServerMessage::decode(&spliced),
            Err(ProtocolError::Truncated)
        );
        // Wrong codec / bad flags.
        let mut raw = good;
        let body_start = FRAME_PREFIX_LEN + 1;
        // codec byte offset in frame body: 8 seq + 1 flag + 8 base + 8 ts + 4 w + 4 h = 33
        raw[body_start + 33] = 99;
        assert_eq!(
            ServerMessage::decode(&raw),
            Err(ProtocolError::Invalid("unknown codec config"))
        );
    }

    #[test]
    fn rejects_excessive_rect_count_without_allocating() {
        let mut body = Vec::new();
        body.extend_from_slice(&1u64.to_le_bytes()); // seq
        body.push(1); // has base
        body.extend_from_slice(&0u64.to_le_bytes());
        body.extend_from_slice(&0u64.to_le_bytes()); // timestamp
        body.extend_from_slice(&2400u32.to_le_bytes());
        body.extend_from_slice(&1080u32.to_le_bytes());
        body.push(1); // codec
        body.extend_from_slice(&((MAX_RECTS + 1) as u32).to_le_bytes());
        let bytes = put_message(KIND_SERVER_FRAME, &body);
        assert_eq!(
            ServerMessage::decode(&bytes),
            Err(ProtocolError::Invalid("too many rects"))
        );
    }
}
