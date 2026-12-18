//! Shared QUIC/TLS transport for RustyMirror.
//!
//! - QUIC (`quinn`) carries TLS-protected, ordered message streams.
//! - On the personal-MVP ADB link, QUIC runs over [`tcp_datagram::TcpDatagramSocket`]
//!   because `adb forward`/`adb reverse` only tunnel TCP.
//! - The host authenticates with a self-signed certificate; the client pins
//!   its SHA-256 fingerprint out of band (see the Phase 3 pairing decision in
//!   `TODO.md`).
//!
//! This crate is platform-free (no Windows/Android dependencies) so both ends
//! use the identical handshake and framing.

#![forbid(unsafe_code)]

pub mod identity;
pub mod tcp_datagram;

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

pub use quinn;
use quinn::rustls;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as TlsError, SignatureScheme};
use rustymirror_protocol::{
    ClientMessage, FRAME_PREFIX_LEN, ProtocolError, ServerMessage, validate_length_prefix,
};

pub use identity::{
    Fingerprint, Identity, decode_identity, encode_identity, fingerprint_hex, generate_identity,
    identity_fingerprint, parse_fingerprint_hex,
};
pub use tcp_datagram::TcpDatagramSocket;

/// ALPN protocol identifier for RustyMirror v1.
pub const ALPN: &[u8] = b"rustymirror/1";

/// Generate a fresh 128-bit pairing token from the OS CSPRNG.
pub fn random_pairing_token()
-> Result<[u8; rustymirror_protocol::PAIRING_TOKEN_LEN], TransportError> {
    let mut token = [0u8; rustymirror_protocol::PAIRING_TOKEN_LEN];
    ring_provider()
        .secure_random
        .fill(&mut token)
        .map_err(|_| TransportError::Config("OS random source failed".into()))?;
    Ok(token)
}

/// Constant-time comparison of two pairing tokens.
pub fn tokens_equal(
    a: &[u8; rustymirror_protocol::PAIRING_TOKEN_LEN],
    b: &[u8; rustymirror_protocol::PAIRING_TOKEN_LEN],
) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Lowercase hex encoding of a pairing token (32 chars).
pub fn token_hex(token: &[u8; rustymirror_protocol::PAIRING_TOKEN_LEN]) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parse a 32-char hex pairing token (whitespace/colons allowed).
pub fn parse_token_hex(
    text: &str,
) -> Result<[u8; rustymirror_protocol::PAIRING_TOKEN_LEN], String> {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    if clean.len() != rustymirror_protocol::PAIRING_TOKEN_LEN * 2 {
        return Err(format!(
            "pairing token must be {} hex chars, got {}",
            rustymirror_protocol::PAIRING_TOKEN_LEN * 2,
            clean.len()
        ));
    }
    let mut out = [0u8; rustymirror_protocol::PAIRING_TOKEN_LEN];
    for (i, byte) in out.iter_mut().enumerate() {
        let hi = hex_nibble(clean.as_bytes()[i * 2])?;
        let lo = hex_nibble(clean.as_bytes()[i * 2 + 1])?;
        *byte = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> Result<u8, String> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(format!("invalid hex character {:?}", c as char)),
    }
}

/// Default host-side ADB loopback port (`adb reverse tcp:47000 tcp:47000`).
pub const DEFAULT_PORT: u16 = 47_000;

/// The QUIC server name used for the self-signed certificate (the verifier
/// authenticates by certificate fingerprint, not by this name).
pub const SERVER_NAME: &str = "rustymirror";

/// Transport-level failures.
#[derive(Debug)]
pub enum TransportError {
    /// TLS/QUIC connection failed or closed.
    Connection(quinn::ConnectionError),
    /// QUIC connect attempt failed.
    Connect(quinn::ConnectError),
    /// Stream read failed.
    Read(quinn::ReadError),
    /// Exact stream read failed (peer finished early).
    ReadExact(quinn::ReadExactError),
    /// Stream write failed.
    Write(quinn::WriteError),
    /// Protocol decode/validation failed.
    Protocol(ProtocolError),
    /// Peer sent an order-dependent message before the handshake completed.
    UnexpectedMessage(&'static str),
    /// Invalid configuration or identity.
    Config(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Connection(e) => write!(f, "connection: {e}"),
            TransportError::Connect(e) => write!(f, "connect: {e}"),
            TransportError::Read(e) => write!(f, "stream read: {e}"),
            TransportError::ReadExact(e) => write!(f, "stream read: {e}"),
            TransportError::Write(e) => write!(f, "stream write: {e}"),
            TransportError::Protocol(e) => write!(f, "protocol: {e}"),
            TransportError::UnexpectedMessage(m) => write!(f, "unexpected message: {m}"),
            TransportError::Config(m) => write!(f, "config: {m}"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<quinn::ConnectionError> for TransportError {
    fn from(e: quinn::ConnectionError) -> Self {
        TransportError::Connection(e)
    }
}
impl From<quinn::ReadError> for TransportError {
    fn from(e: quinn::ReadError) -> Self {
        TransportError::Read(e)
    }
}
impl From<quinn::ReadExactError> for TransportError {
    fn from(e: quinn::ReadExactError) -> Self {
        TransportError::ReadExact(e)
    }
}
impl From<quinn::WriteError> for TransportError {
    fn from(e: quinn::WriteError) -> Self {
        TransportError::Write(e)
    }
}
impl From<ProtocolError> for TransportError {
    fn from(e: ProtocolError) -> Self {
        TransportError::Protocol(e)
    }
}

// ring is used (not aws-lc-rs) for straightforward aarch64-linux-android
// cross-compilation; rustls marks its ring provider deprecated for lacking
// post-quantum algorithms, which is acceptable for the personal ADB MVP.
#[allow(deprecated)]
fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // A provider may already be installed by another caller/host process.
        let _ = ring_provider().install_default();
    });
}

/// Transport parameters shared by both ends.
///
/// Keep-alive is disabled and the idle timeout is disabled so a static
/// screen sends no packets at all (quality bar: static ⇒ ~no packets).
/// Liveness is instead tied to the ADB tunnel TCP stream: when the cable is
/// pulled, the stream closes and the endpoint/connection reports an error.
pub fn transport_config() -> quinn::TransportConfig {
    let mut tc = quinn::TransportConfig::default();
    tc.keep_alive_interval(None);
    tc.max_idle_timeout(None);
    // One frame at a time is in flight at the application layer; keep QUIC's
    // own stream buffers bounded so backpressure reaches the frame sender
    // instead of accumulating stale frames.
    tc.stream_receive_window(quinn::VarInt::from_u32(4 * 1024 * 1024));
    tc.send_window(8 * 1024 * 1024);
    tc
}

/// Build the host (server) QUIC config from a TLS identity.
pub fn server_config(identity: &Identity) -> Result<quinn::ServerConfig, TransportError> {
    install_crypto_provider();
    let provider = Arc::new(ring_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| TransportError::Config(format!("tls versions: {e}")))?
        .with_no_client_auth()
        .with_single_cert(
            vec![identity.cert_der.clone()],
            identity.key_der.clone_key(),
        )
        .map_err(|e| TransportError::Config(format!("tls server config: {e}")))?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let quic = quinn::crypto::rustls::QuicServerConfig::try_from(tls)
        .map_err(|e| TransportError::Config(format!("quic server config: {e}")))?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(quic));
    cfg.transport_config(Arc::new(transport_config()));
    Ok(cfg)
}

/// Build the client QUIC config that accepts only the pinned certificate.
pub fn client_config(expected: Fingerprint) -> Result<quinn::ClientConfig, TransportError> {
    install_crypto_provider();
    let provider = Arc::new(ring_provider());
    let verifier = Arc::new(PinnedCertVerifier {
        expected,
        provider: provider.clone(),
    });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| TransportError::Config(format!("tls versions: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let quic = quinn::crypto::rustls::QuicClientConfig::try_from(tls)
        .map_err(|e| TransportError::Config(format!("quic client config: {e}")))?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(quic));
    cfg.transport_config(Arc::new(transport_config()));
    Ok(cfg)
}

/// Create a host-side QUIC endpoint bound to an accepted tunnel socket.
pub fn server_endpoint(
    socket: Arc<dyn quinn::AsyncUdpSocket>,
    server_config: quinn::ServerConfig,
) -> Result<quinn::Endpoint, TransportError> {
    let runtime = quinn::default_runtime()
        .ok_or_else(|| TransportError::Config("quinn runtime unavailable".into()))?;
    quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        Some(server_config),
        socket,
        runtime,
    )
    .map_err(|e| TransportError::Config(format!("server endpoint: {e}")))
}

/// Create a client-side QUIC endpoint bound to a tunnel socket.
pub fn client_endpoint(
    socket: Arc<dyn quinn::AsyncUdpSocket>,
    client_config: quinn::ClientConfig,
) -> Result<quinn::Endpoint, TransportError> {
    let runtime = quinn::default_runtime()
        .ok_or_else(|| TransportError::Config("quinn runtime unavailable".into()))?;
    let mut endpoint = quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        None,
        socket,
        runtime,
    )
    .map_err(|e| TransportError::Config(format!("client endpoint: {e}")))?;
    endpoint.set_default_client_config(client_config);
    Ok(endpoint)
}

/// Connect a client endpoint to the synthetic peer address used by its
/// tunnel socket.
pub fn connect_tunnel(
    endpoint: &quinn::Endpoint,
    peer: SocketAddr,
) -> Result<quinn::Connecting, TransportError> {
    endpoint
        .connect(peer, SERVER_NAME)
        .map_err(TransportError::Connect)
}

/// TLS certificate verifier that authenticates the peer solely by the
/// SHA-256 fingerprint of its leaf certificate (self-signed, personal MVP).
#[derive(Debug)]
struct PinnedCertVerifier {
    expected: Fingerprint,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let actual = identity_fingerprint(end_entity);
        if actual == self.expected {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::General("certificate fingerprint mismatch".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Read one complete length-prefixed message from a QUIC stream.
/// Returns `Ok(None)` on a clean end-of-stream between messages.
pub async fn read_framed(recv: &mut quinn::RecvStream) -> Result<Option<Vec<u8>>, TransportError> {
    let mut prefix = [0u8; FRAME_PREFIX_LEN];
    let mut filled = 0usize;
    while filled < FRAME_PREFIX_LEN {
        match recv.read(&mut prefix[filled..]).await? {
            None => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(ProtocolError::Truncated.into());
            }
            Some(0) => {
                if filled == 0 {
                    return Ok(None);
                }
                return Err(ProtocolError::Truncated.into());
            }
            Some(n) => filled += n,
        }
    }
    let declared = u32::from_le_bytes(prefix) as usize;
    let body_len = validate_length_prefix(declared)?;
    let mut body = vec![0u8; body_len];
    recv.read_exact(&mut body).await?;
    let mut framed = Vec::with_capacity(FRAME_PREFIX_LEN + body_len);
    framed.extend_from_slice(&prefix);
    framed.extend_from_slice(&body);
    Ok(Some(framed))
}

/// Read and decode one [`ClientMessage`].
pub async fn read_client_message(
    recv: &mut quinn::RecvStream,
) -> Result<Option<ClientMessage>, TransportError> {
    match read_framed(recv).await? {
        Some(bytes) => Ok(Some(ClientMessage::decode(&bytes)?)),
        None => Ok(None),
    }
}

/// Read and decode one [`ServerMessage`].
pub async fn read_server_message(
    recv: &mut quinn::RecvStream,
) -> Result<Option<ServerMessage>, TransportError> {
    match read_framed(recv).await? {
        Some(bytes) => Ok(Some(ServerMessage::decode(&bytes)?)),
        None => Ok(None),
    }
}

/// Write one [`ClientMessage`] to a QUIC stream.
pub async fn write_client_message(
    send: &mut quinn::SendStream,
    msg: &ClientMessage,
) -> Result<(), TransportError> {
    send.write_all(&msg.encode()).await?;
    Ok(())
}

/// Write one [`ServerMessage`] to a QUIC stream.
pub async fn write_server_message(
    send: &mut quinn::SendStream,
    msg: &ServerMessage,
) -> Result<(), TransportError> {
    send.write_all(&msg.encode()).await?;
    Ok(())
}

/// FNV-1a 64-bit checksum used by host/client acceptance harnesses to
/// compare reconstructed framebuffers by value without shipping raw RGB.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Wait for a `Duration` while the peer is idle (used by tests/harnesses).
pub async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustymirror_protocol::{CodecConfig, Frame, Rect, RectUpdate, Resolution};
    use tokio::net::{TcpListener, TcpStream};

    fn test_frame() -> Frame {
        Frame {
            seq: 1,
            base_seq: None,
            timestamp_us: 42,
            resolution: Resolution::new(64, 32),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![RectUpdate {
                rect: Rect::new(0, 0, 64, 32),
                payload: vec![1, 2, 3, 4, 5],
            }],
        }
    }

    async fn tunnel_pair() -> (
        Arc<tcp_datagram::TcpDatagramSocket>,
        Arc<tcp_datagram::TcpDatagramSocket>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept = tokio::spawn(async move { listener.accept().await.unwrap().0 });
        let client_tcp = TcpStream::connect(addr).await.unwrap();
        let server_tcp = accept.await.unwrap();
        let server_sock = tcp_datagram::TcpDatagramSocket::new(
            server_tcp,
            tcp_datagram::server_local_addr(),
            tcp_datagram::client_local_addr(),
        )
        .unwrap();
        let client_sock = tcp_datagram::TcpDatagramSocket::new(
            client_tcp,
            tcp_datagram::client_local_addr(),
            tcp_datagram::server_local_addr(),
        )
        .unwrap();
        (server_sock, client_sock)
    }

    async fn step<T>(name: &str, fut: impl std::future::Future<Output = T>) -> T {
        match tokio::time::timeout(Duration::from_secs(5), fut).await {
            Ok(v) => v,
            Err(_) => panic!("timeout at step: {name}"),
        }
    }

    #[tokio::test]
    async fn quic_session_over_tcp_tunnel() {
        let identity = generate_identity().unwrap();
        let expected = identity.fingerprint();
        let server_tls = server_config(&identity).unwrap();
        let client_tls = client_config(expected).unwrap();

        let (server_sock, client_sock) = tunnel_pair().await;
        let server_ep = server_endpoint(server_sock, server_tls).unwrap();
        let client_ep = client_endpoint(client_sock, client_tls).unwrap();

        let server_task = tokio::spawn(async move {
            let incoming = step("server accept", server_ep.accept())
                .await
                .expect("incoming");
            let conn = step("server connecting", incoming.into_future())
                .await
                .expect("connecting");
            let (mut send, mut recv) = step("server accept_bi", conn.accept_bi())
                .await
                .expect("bi stream");
            let hello = step("server read hello", read_client_message(&mut recv))
                .await
                .expect("read hello")
                .expect("hello present");
            assert_eq!(
                hello,
                ClientMessage::Hello {
                    protocol_version: rustymirror_protocol::PROTOCOL_VERSION,
                    pairing_token: [5; rustymirror_protocol::PAIRING_TOKEN_LEN],
                }
            );
            step(
                "server write ack",
                write_server_message(
                    &mut send,
                    &ServerMessage::HelloAck {
                        protocol_version: rustymirror_protocol::PROTOCOL_VERSION,
                        codec: CodecConfig::RegionPngRgb8,
                    },
                ),
            )
            .await
            .unwrap();
            step(
                "server write frame",
                write_server_message(&mut send, &ServerMessage::Frame(test_frame())),
            )
            .await
            .unwrap();
            send.finish().unwrap();
            step("server conn closed", conn.closed()).await;
            server_ep.close(quinn::VarInt::from_u32(0), b"done");
        });

        let connecting = connect_tunnel(&client_ep, tcp_datagram::server_local_addr()).unwrap();
        let conn = step("client connecting", connecting)
            .await
            .expect("client connected");
        let (mut send, mut recv) = step("client open_bi", conn.open_bi()).await.unwrap();
        step(
            "client write hello",
            write_client_message(
                &mut send,
                &ClientMessage::Hello {
                    protocol_version: rustymirror_protocol::PROTOCOL_VERSION,
                    pairing_token: [5; rustymirror_protocol::PAIRING_TOKEN_LEN],
                },
            ),
        )
        .await
        .unwrap();
        let ack = step("client read ack", read_server_message(&mut recv))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(ack, ServerMessage::HelloAck { .. }));
        let frame = step("client read frame", read_server_message(&mut recv))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame, ServerMessage::Frame(test_frame()));
        assert_eq!(
            step("client read eof", read_server_message(&mut recv))
                .await
                .unwrap(),
            None
        );

        conn.close(quinn::VarInt::from_u32(0), b"done");
        step("client conn closed", conn.closed()).await;
        let _ = step("server task", server_task).await;
    }

    #[test]
    fn token_helpers_round_trip() {
        let t = random_pairing_token().unwrap();
        assert_ne!(t, [0u8; 16]);
        let hex = token_hex(&t);
        assert_eq!(hex.len(), 32);
        assert_eq!(parse_token_hex(&hex).unwrap(), t);
        assert!(parse_token_hex("abc").is_err());
        assert!(tokens_equal(&t, &t));
        let mut other = t;
        other[0] ^= 1;
        assert!(!tokens_equal(&t, &other));
    }

    #[tokio::test]
    async fn wrong_fingerprint_is_rejected() {
        let identity = generate_identity().unwrap();
        let wrong = [0xAAu8; 32];
        let server_tls = server_config(&identity).unwrap();
        let client_tls = client_config(wrong).unwrap();

        let (server_sock, client_sock) = tunnel_pair().await;
        let server_ep = server_endpoint(server_sock, server_tls).unwrap();
        let client_ep = client_endpoint(client_sock, client_tls).unwrap();
        let server_task = tokio::spawn(async move {
            if let Some(incoming) = server_ep.accept().await {
                let _ = incoming.await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        });

        let connecting = connect_tunnel(&client_ep, tcp_datagram::server_local_addr()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(3), connecting).await;
        match result {
            Ok(Err(_)) => {}
            Ok(Ok(conn)) => {
                // Some TLS stacks only surface the alert on first stream use.
                let stream = tokio::time::timeout(Duration::from_secs(1), conn.open_bi()).await;
                assert!(stream.is_err() || stream.unwrap().is_err());
            }
            Err(_) => panic!("wrong fingerprint should not hang"),
        }
        client_ep.close(quinn::VarInt::from_u32(1), b"reject");
        let _ = server_task.await;
    }
}
