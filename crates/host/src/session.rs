//! Host QUIC session server: handshake, pairing-token check, and the
//! latest-only frame loop.
//!
//! Backpressure model:
//! - the capture thread publishes only the newest snapshot into a
//!   single-slot `watch` channel; intermediate captures are overwritten,
//! - the session encodes at most one frame at a time on a blocking pool,
//! - `write_all` awaits QUIC flow control before the next frame is encoded,
//! - while a frame is being encoded/sent, newer captures coalesce in the
//!   watch slot, so stale frames are dropped, never queued.
//!
//! Every session starts with a keyframe; resolution changes, forced resync
//! requests, and >60 % tile damage also produce keyframes.

use std::sync::Arc;
use std::time::Instant;

use rustymirror_protocol::{
    ClientMessage, CodecConfig, ErrorCode, PAIRING_TOKEN_LEN, PROTOCOL_VERSION, ServerMessage,
};
use rustymirror_transport::quinn;
use rustymirror_transport::{self as transport, TcpDatagramSocket, TransportError};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

use crate::encode::{PngMode, Snapshot, encode_snapshot};

/// Per-tunnel configuration supplied by the host binary.
#[derive(Debug, Clone)]
pub struct SessionParams {
    pub server_config: quinn::ServerConfig,
    pub pairing_token: [u8; PAIRING_TOKEN_LEN],
    pub png_mode: PngMode,
}

/// Statistics/outcome for one client session.
#[derive(Debug, Clone, Default)]
pub struct SessionOutcome {
    pub reason: String,
    pub handshake_ok: bool,
    pub duration_ms: u64,
    pub frames_sent: u64,
    pub keyframes: u64,
    pub updates: u64,
    pub rects_sent: u64,
    pub app_bytes_sent: u64,
    pub identical_skipped: u64,
    pub superseded: u64,
    pub keyframe_requests: u64,
    pub forced_keyframes: u64,
    pub encode_frames: u64,
    pub encode_us_total: u64,
    pub encode_us_max: u64,
    pub png_balanced_frames: u64,
    pub png_fast_frames: u64,
    pub tunnel_bytes_tx: u64,
    pub tunnel_bytes_rx: u64,
    pub last_seq: Option<u64>,
    pub last_ref: Option<Arc<Snapshot>>,
    pub resolution: Option<(u32, u32)>,
}

impl SessionOutcome {
    /// One-line key=value summary for logs/scripts.
    pub fn summary(&self) -> String {
        let encode_ms_total = self.encode_us_total as f64 / 1000.0;
        let encode_ms_max = self.encode_us_max as f64 / 1000.0;
        let last_seq = self
            .last_seq
            .map(|v| v.to_string())
            .unwrap_or_else(|| "none".into());
        let last_ref_hash = self
            .last_ref
            .as_ref()
            .map(|snap| rustymirror_transport::fnv1a64(&snap.rgb));
        let last_ref = last_ref_hash
            .map(|v| format!("{v:016x}"))
            .unwrap_or_else(|| "none".into());
        let resolution = self
            .resolution
            .map(|(w, h)| format!("{w}x{h}"))
            .unwrap_or_else(|| "none".into());
        format!(
            "reason={} handshake_ok={} duration_ms={} frames_sent={} keyframes={} updates={} rects_sent={} app_bytes_sent={} identical_skipped={} superseded={} keyframe_requests={} forced_keyframes={} encode_frames={} encode_ms_total={:.3} encode_ms_max={:.3} png_balanced_frames={} png_fast_frames={} tunnel_bytes_tx={} tunnel_bytes_rx={} last_seq={} last_ref_fnv1a64={} resolution={}",
            self.reason,
            self.handshake_ok,
            self.duration_ms,
            self.frames_sent,
            self.keyframes,
            self.updates,
            self.rects_sent,
            self.app_bytes_sent,
            self.identical_skipped,
            self.superseded,
            self.keyframe_requests,
            self.forced_keyframes,
            self.encode_frames,
            encode_ms_total,
            encode_ms_max,
            self.png_balanced_frames,
            self.png_fast_frames,
            self.tunnel_bytes_tx,
            self.tunnel_bytes_rx,
            last_seq,
            last_ref,
            resolution,
        )
    }
}

#[derive(Debug)]
enum ControlEvent {
    Keyframe,
    Closed,
}

/// Run one session over an accepted ADB TCP tunnel.
///
/// The future finishes when the client disconnects, the tunnel errors, or
/// `shutdown` becomes true. `snapshots` is the latest-frame watch receiver
/// shared with the capture thread.
pub async fn run_tunnel(
    stream: TcpStream,
    params: SessionParams,
    snapshots: watch::Receiver<Option<Arc<Snapshot>>>,
    mut shutdown: watch::Receiver<bool>,
) -> SessionOutcome {
    let started = Instant::now();
    let mut outcome = SessionOutcome::default();

    let socket = match TcpDatagramSocket::new(
        stream,
        rustymirror_transport::tcp_datagram::server_local_addr(),
        rustymirror_transport::tcp_datagram::client_local_addr(),
    ) {
        Ok(s) => s,
        Err(e) => {
            outcome.reason = format!("tunnel-socket: {e}");
            outcome.duration_ms = started.elapsed().as_millis() as u64;
            return outcome;
        }
    };
    let endpoint = match transport::server_endpoint(socket.clone(), params.server_config.clone()) {
        Ok(ep) => ep,
        Err(e) => {
            outcome.reason = format!("endpoint: {e}");
            outcome.tunnel_bytes_tx = socket.bytes_tx();
            outcome.tunnel_bytes_rx = socket.bytes_rx();
            outcome.duration_ms = started.elapsed().as_millis() as u64;
            return outcome;
        }
    };

    match session_body(&endpoint, &params, snapshots, &mut shutdown, &mut outcome).await {
        Ok(reason) => outcome.reason = reason,
        Err(e) => outcome.reason = format!("transport-error: {e}"),
    }

    endpoint.close(quinn::VarInt::from_u32(0), b"closed");
    outcome.tunnel_bytes_tx = socket.bytes_tx();
    outcome.tunnel_bytes_rx = socket.bytes_rx();
    outcome.duration_ms = started.elapsed().as_millis() as u64;
    outcome
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            return;
        }
        if *rx.borrow() {
            return;
        }
    }
}

async fn session_body(
    endpoint: &quinn::Endpoint,
    params: &SessionParams,
    mut snapshots: watch::Receiver<Option<Arc<Snapshot>>>,
    shutdown: &mut watch::Receiver<bool>,
    outcome: &mut SessionOutcome,
) -> Result<String, TransportError> {
    let incoming = tokio::select! {
        r = endpoint.accept() => match r {
            Some(inc) => inc,
            None => return Ok("endpoint-closed".into()),
        },
        _ = wait_shutdown(shutdown) => return Ok("shutdown".into()),
    };
    let conn = tokio::select! {
        r = incoming.into_future() => r.map_err(TransportError::Connection)?,
        _ = wait_shutdown(shutdown) => return Ok("shutdown".into()),
    };
    let (mut send, mut recv) = tokio::select! {
        r = tokio::time::timeout(std::time::Duration::from_secs(5), conn.accept_bi()) => match r {
            Ok(r) => r?,
            Err(_) => {
                conn.close(quinn::VarInt::from_u32(3), b"handshake timeout");
                return Ok("handshake-timeout".into());
            }
        },
        _ = wait_shutdown(shutdown) => return Ok("shutdown".into()),
    };

    // Handshake: Hello must be the first client message.
    let hello = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport::read_client_message(&mut recv),
    )
    .await
    {
        Ok(Ok(Some(msg))) => msg,
        Ok(Ok(None)) => return Ok("eof-before-hello".into()),
        Ok(Err(e)) => return Ok(format!("bad-hello: {e}")),
        Err(_) => {
            conn.close(quinn::VarInt::from_u32(3), b"hello timeout");
            return Ok("handshake-timeout".into());
        }
    };
    let (protocol_version, pairing_token) = match hello {
        ClientMessage::Hello {
            protocol_version,
            pairing_token,
        } => (protocol_version, pairing_token),
        other => return Ok(format!("expected-hello, got {other:?}")),
    };
    if protocol_version != PROTOCOL_VERSION {
        let _ = transport::write_server_message(
            &mut send,
            &ServerMessage::Error {
                code: ErrorCode::VersionMismatch,
            },
        )
        .await;
        let _ = send.finish();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        conn.close(quinn::VarInt::from_u32(1), b"version mismatch");
        return Ok("version-mismatch".into());
    }
    if !transport::tokens_equal(&pairing_token, &params.pairing_token) {
        let _ = transport::write_server_message(
            &mut send,
            &ServerMessage::Error {
                code: ErrorCode::Unauthorized,
            },
        )
        .await;
        let _ = send.finish();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        conn.close(quinn::VarInt::from_u32(2), b"unauthorized");
        return Ok("unauthorized".into());
    }
    transport::write_server_message(
        &mut send,
        &ServerMessage::HelloAck {
            protocol_version: PROTOCOL_VERSION,
            codec: CodecConfig::RegionPngRgb8,
        },
    )
    .await?;
    outcome.handshake_ok = true;

    // Dedicated reader for client control messages (RequestKeyframe).
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        loop {
            match transport::read_client_message(&mut recv).await {
                Ok(Some(ClientMessage::RequestKeyframe { .. })) => {
                    if ctrl_tx.send(ControlEvent::Keyframe).is_err() {
                        break;
                    }
                }
                Ok(Some(ClientMessage::Hello { .. })) | Ok(None) | Err(_) => {
                    let _ = ctrl_tx.send(ControlEvent::Closed);
                    break;
                }
            }
        }
    });

    let result = frame_loop(
        &conn,
        &mut send,
        params,
        &mut snapshots,
        shutdown,
        &mut ctrl_rx,
        outcome,
    )
    .await;
    reader.abort();
    let _ = send.finish();
    result
}

async fn frame_loop(
    conn: &quinn::Connection,
    send: &mut quinn::SendStream,
    params: &SessionParams,
    snapshots: &mut watch::Receiver<Option<Arc<Snapshot>>>,
    shutdown: &mut watch::Receiver<bool>,
    ctrl_rx: &mut mpsc::UnboundedReceiver<ControlEvent>,
    outcome: &mut SessionOutcome,
) -> Result<String, TransportError> {
    let mut pending: Option<Arc<Snapshot>> = snapshots.borrow_and_update().clone();
    let mut last_ref: Option<Arc<Snapshot>> = None;
    let mut last_seen_capture_seq = 0u64;
    let mut force_keyframe = false;
    let mut next_seq = 1u64;

    loop {
        while let Ok(ev) = ctrl_rx.try_recv() {
            match ev {
                ControlEvent::Keyframe => {
                    outcome.keyframe_requests += 1;
                    force_keyframe = true;
                }
                ControlEvent::Closed => return Ok("client-closed".into()),
            }
        }
        if *shutdown.borrow_and_update() {
            return Ok("shutdown".into());
        }
        if force_keyframe && pending.is_none() {
            pending = snapshots.borrow_and_update().clone();
        }
        if pending.is_none() {
            tokio::select! {
                biased;
                changed = snapshots.changed() => {
                    if changed.is_err() {
                        return Ok("capture-channel-closed".into());
                    }
                    pending = snapshots.borrow_and_update().clone();
                }
                ev = ctrl_rx.recv() => {
                    match ev {
                        Some(ControlEvent::Keyframe) => {
                            outcome.keyframe_requests += 1;
                            force_keyframe = true;
                        }
                        Some(ControlEvent::Closed) | None => return Ok("client-closed".into()),
                    }
                }
                _ = conn.closed() => return Ok("client-closed".into()),
                _ = wait_shutdown(shutdown) => return Ok("shutdown".into()),
            }
            continue;
        }

        let snap = pending.take().expect("pending checked");
        if snap.capture_seq > last_seen_capture_seq {
            if last_seen_capture_seq > 0 && snap.capture_seq > last_seen_capture_seq + 1 {
                outcome.superseded += snap.capture_seq - last_seen_capture_seq - 1;
            }
            last_seen_capture_seq = snap.capture_seq;
        }

        let forced = force_keyframe;
        let seq = next_seq;
        let reference = last_ref.clone();
        let mode = params.png_mode;
        let snap_for_encode = snap.clone();
        let encode_result = tokio::task::spawn_blocking(move || {
            encode_snapshot(&snap_for_encode, reference.as_deref(), seq, forced, mode)
        })
        .await
        .map_err(|e| TransportError::Config(format!("encode task join: {e}")))?;
        let encoded = match encode_result {
            Ok(v) => v,
            Err(e) => return Ok(format!("encode-error: {e}")),
        };

        let Some(upd) = encoded else {
            outcome.identical_skipped += 1;
            last_ref = Some(snap);
            outcome.last_ref = last_ref.clone();
            continue;
        };
        outcome.encode_frames += 1;
        outcome.encode_us_total += upd.encode_us;
        outcome.encode_us_max = outcome.encode_us_max.max(upd.encode_us);
        if upd.compression == "balanced" {
            outcome.png_balanced_frames += 1;
        } else {
            outcome.png_fast_frames += 1;
        }
        let wire_bytes = upd.wire_bytes;
        let is_keyframe = upd.keyframe;
        let rects = upd.rects as u64;
        let resolution = (upd.frame.resolution.width, upd.frame.resolution.height);
        let msg = ServerMessage::Frame(upd.frame);
        let send_result = tokio::select! {
            r = transport::write_server_message(send, &msg) => r,
            _ = wait_shutdown(shutdown) => return Ok("shutdown".into()),
        };
        if let Err(e) = send_result {
            return Ok(format!("send-failed: {e}"));
        }

        outcome.frames_sent += 1;
        outcome.app_bytes_sent += wire_bytes;
        outcome.rects_sent += rects;
        if is_keyframe {
            outcome.keyframes += 1;
        } else {
            outcome.updates += 1;
        }
        if forced {
            outcome.forced_keyframes += 1;
            force_keyframe = false;
        }
        outcome.last_seq = Some(seq);
        outcome.resolution = Some(resolution);
        next_seq += 1;
        last_ref = Some(snap);
        outcome.last_ref = last_ref.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustymirror_protocol::{CodecConfig, Frame, Resolution};
    use rustymirror_transport::{
        Identity, client_config, client_endpoint, connect_tunnel, generate_identity,
        read_server_message, server_config, write_client_message,
    };
    use std::io::Cursor;
    use std::time::Duration;
    use tokio::net::TcpListener;

    fn decode_png(payload: &[u8], w: u32, h: u32) -> Vec<u8> {
        let mut dec = png::Decoder::new(Cursor::new(payload));
        dec.set_transformations(png::Transformations::IDENTITY);
        let mut reader = dec.read_info().expect("png info");
        let mut buf = vec![0u8; reader.output_buffer_size().expect("png size")];
        let info = reader.next_frame(&mut buf).expect("png frame");
        assert_eq!(info.width, w);
        assert_eq!(info.height, h);
        assert_eq!(info.color_type, png::ColorType::Rgb);
        buf.truncate(w as usize * h as usize * 3);
        buf
    }

    fn apply(frame: &Frame, fb: &mut Vec<u8>) {
        let w = frame.resolution.width as usize;
        if frame.base_seq.is_none() {
            assert_eq!(frame.rects.len(), 1);
            let r = frame.rects[0].rect;
            assert_eq!(
                (r.x, r.y, r.width, r.height),
                (0, 0, frame.resolution.width, frame.resolution.height)
            );
            *fb = decode_png(&frame.rects[0].payload, r.width, r.height);
            return;
        }
        for ru in &frame.rects {
            let r = ru.rect;
            let px = decode_png(&ru.payload, r.width, r.height);
            for y in 0..r.height as usize {
                let src = y * r.width as usize * 3;
                let dst = ((r.y as usize + y) * w + r.x as usize) * 3;
                fb[dst..dst + r.width as usize * 3]
                    .copy_from_slice(&px[src..src + r.width as usize * 3]);
            }
        }
    }

    fn snapshot(
        capture_seq: u64,
        w: u32,
        h: u32,
        fill: impl Fn(usize, usize) -> [u8; 3],
    ) -> Snapshot {
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for y in 0..h as usize {
            for x in 0..w as usize {
                rgb.extend_from_slice(&fill(x, y));
            }
        }
        Snapshot {
            width: w,
            height: h,
            rgb,
            timestamp_us: 1_000_000 + capture_seq * 16_000,
            capture_seq,
        }
    }

    fn test_params(identity: &Identity, token: [u8; 16]) -> SessionParams {
        SessionParams {
            server_config: server_config(identity).unwrap(),
            pairing_token: token,
            png_mode: PngMode::Auto,
        }
    }

    async fn next_frame(recv: &mut quinn::RecvStream) -> Frame {
        match tokio::time::timeout(Duration::from_secs(5), read_server_message(recv))
            .await
            .expect("message timeout")
            .expect("read ok")
            .expect("message present")
        {
            ServerMessage::Frame(f) => f,
            other => panic!("unexpected message {other:?}"),
        }
    }

    #[tokio::test]
    async fn keyframe_update_resync_and_pixel_exact_reconstruction() {
        let identity = generate_identity().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (watch_tx, watch_rx) = watch::channel(None);
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        let params = test_params(&identity, [9u8; 16]);
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            run_tunnel(stream, params, watch_rx, shutdown_rx).await
        });

        let client_tcp = TcpStream::connect(addr).await.unwrap();
        let sock = TcpDatagramSocket::new(
            client_tcp,
            rustymirror_transport::tcp_datagram::client_local_addr(),
            rustymirror_transport::tcp_datagram::server_local_addr(),
        )
        .unwrap();
        let cfg = client_config(identity.fingerprint()).unwrap();
        let ep = client_endpoint(sock, cfg).unwrap();
        let conn = connect_tunnel(
            &ep,
            rustymirror_transport::tcp_datagram::server_local_addr(),
        )
        .unwrap()
        .await
        .unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_client_message(
            &mut send,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                pairing_token: [9u8; 16],
            },
        )
        .await
        .unwrap();
        let ack = read_server_message(&mut recv).await.unwrap().unwrap();
        assert!(matches!(
            ack,
            ServerMessage::HelloAck {
                codec: CodecConfig::RegionPngRgb8,
                ..
            }
        ));

        // Session start: first snapshot yields a keyframe.
        let s1 = snapshot(1, 160, 96, |x, y| [(x % 251) as u8, (y % 241) as u8, 5]);
        watch_tx.send_replace(Some(Arc::new(s1.clone())));
        let f1 = next_frame(&mut recv).await;
        assert_eq!(f1.base_seq, None);
        assert_eq!(f1.seq, 1);
        let mut fb = Vec::new();
        apply(&f1, &mut fb);
        assert_eq!(fb, s1.rgb);

        // Identical snapshot sends nothing; a later change is still seq 2
        // with base_seq 1 (proves the duplicate was dropped, not queued).
        let mut s2 = s1.clone();
        s2.capture_seq = 2;
        watch_tx.send_replace(Some(Arc::new(s2)));
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut s3 = s1.clone();
        s3.capture_seq = 3;
        for y in 40..48 {
            for x in 50..70 {
                let o = (y * 160 + x) * 3;
                s3.rgb[o..o + 3].copy_from_slice(&[255, 0, 0]);
            }
        }
        watch_tx.send_replace(Some(Arc::new(s3.clone())));
        let f2 = next_frame(&mut recv).await;
        assert_eq!(f2.seq, 2);
        assert_eq!(f2.base_seq, Some(1));
        apply(&f2, &mut fb);
        assert_eq!(fb, s3.rgb);

        // RequestKeyframe forces a keyframe even without a content change.
        write_client_message(
            &mut send,
            &ClientMessage::RequestKeyframe {
                reason: rustymirror_protocol::KeyframeReason::Resync,
            },
        )
        .await
        .unwrap();
        let f3 = next_frame(&mut recv).await;
        assert_eq!(f3.seq, 3);
        assert_eq!(f3.base_seq, None);
        apply(&f3, &mut fb);
        assert_eq!(fb, s3.rgb);

        // Resolution change forces another keyframe with the new size.
        let s4 = snapshot(4, 64, 48, |x, y| [x as u8, y as u8, 99]);
        watch_tx.send_replace(Some(Arc::new(s4.clone())));
        let f4 = next_frame(&mut recv).await;
        assert_eq!(f4.base_seq, None);
        assert_eq!(f4.resolution, Resolution::new(64, 48));
        apply(&f4, &mut fb);
        assert_eq!(fb, s4.rgb);

        conn.close(quinn::VarInt::from_u32(0), b"done");
        let outcome = tokio::time::timeout(Duration::from_secs(3), server_task)
            .await
            .expect("server task timed out")
            .unwrap();
        assert!(outcome.handshake_ok);
        assert!(outcome.frames_sent >= 4);
        assert!(outcome.keyframes >= 3);
    }

    #[tokio::test]
    async fn wrong_pairing_token_is_rejected() {
        let identity = generate_identity().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (_watch_tx, watch_rx) = watch::channel(None);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let params = test_params(&identity, [9u8; 16]);
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            run_tunnel(stream, params, watch_rx, shutdown_rx).await
        });

        let client_tcp = TcpStream::connect(addr).await.unwrap();
        let sock = TcpDatagramSocket::new(
            client_tcp,
            rustymirror_transport::tcp_datagram::client_local_addr(),
            rustymirror_transport::tcp_datagram::server_local_addr(),
        )
        .unwrap();
        let cfg = client_config(identity.fingerprint()).unwrap();
        let ep = client_endpoint(sock, cfg).unwrap();
        let conn = connect_tunnel(
            &ep,
            rustymirror_transport::tcp_datagram::server_local_addr(),
        )
        .unwrap()
        .await
        .unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_client_message(
            &mut send,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                pairing_token: [1u8; 16],
            },
        )
        .await
        .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(5), read_server_message(&mut recv))
            .await
            .expect("timeout")
            .expect("read")
            .expect("message");
        assert_eq!(
            msg,
            ServerMessage::Error {
                code: ErrorCode::Unauthorized
            }
        );
        let outcome = tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .expect("session timeout")
            .unwrap();
        assert_eq!(outcome.reason, "unauthorized");
        assert!(!outcome.handshake_ok);
        let _ = shutdown_tx;
    }
}
