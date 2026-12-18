//! RustyMirror Phase 3 acceptance harness (device-side client).
//!
//! This binary is the "real" protocol client used to validate the USB dev
//! link end-to-end before the Rune Android app lands (Phase 4): it opens the
//! ADB-reversed TCP tunnel to the host, pins the host's TLS certificate by
//! SHA-256 fingerprint, presents the pairing token, decodes every PNG rect,
//! validates keyframe / `base_seq` sequencing, asks for a fresh keyframe on
//! any mismatch or decode error, and prints bandwidth + reconstructed-frame
//! checksums so the host log can be compared pixel-for-pixel.
//!
//! Build for the docked Redmi Note 12 Turbo:
//!   cargo build --release --target aarch64-linux-android --bin rm-harness
//! Push and run from `/data/local/tmp` after `adb reverse tcp:47000 tcp:47000`.
//!
//! It also runs on the host for loopback smoke tests. Exit code 0 means at
//! least one session completed the handshake and no fatal server/auth error
//! occurred; all counters and hashes are printed as `key=value` lines.

#![forbid(unsafe_code)]

use std::io::{Cursor, Write};
use std::time::{Duration, Instant};

use rustymirror_protocol::{
    ClientMessage, CodecConfig, Frame, KeyframeReason, PAIRING_TOKEN_LEN, PROTOCOL_VERSION,
    ServerMessage,
};
use rustymirror_transport::tcp_datagram;
use rustymirror_transport::{
    TcpDatagramSocket, client_config, client_endpoint, connect_tunnel, fingerprint_hex, fnv1a64,
    parse_fingerprint_hex, parse_token_hex, read_framed, write_client_message,
};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

/// Bound on TCP/QUIC/handshake before giving up on one attempt.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Pause between reconnect attempts (unplug/replug window).
const RETRY_DELAY: Duration = Duration::from_millis(200);

type Fingerprint = [u8; 32];
type Token = [u8; PAIRING_TOKEN_LEN];

struct Args {
    host: String,
    fingerprint: Fingerprint,
    token: Token,
    duration_ms: u64,
    stats_every_ms: u64,
    decode_delay_ms: u64,
    label: String,
    once: bool,
}

fn print_usage() {
    eprintln!(
        "usage: rm-harness --fingerprint <64-hex> --token <32-hex> [options]\n\
         \n\
         options:\n\
         \x20 --host <ip:port>        host loopback endpoint (default 127.0.0.1:47000)\n\
         \x20 --duration-ms <ms>      total run budget, 0 = until Ctrl-C (default 15000)\n\
         \x20 --stats-every-ms <ms>   STATS interval, 0 = off (default 1000)\n\
         \x20 --decode-delay-ms <ms>  per-frame client delay to test backpressure (default 0)\n\
         \x20 --label <name>          label included in emitted lines (default harness)\n\
         \x20 --once                  exit after the first connection attempt\n\
         \n\
         the fingerprint and token are printed by the host `serve` binary;\n\
         this is the personal-MVP pairing step (see TODO.md Phase 3)."
    );
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut host = "127.0.0.1:47000".to_string();
    let mut fingerprint: Option<Fingerprint> = None;
    let mut token: Option<Token> = None;
    let mut duration_ms: u64 = 15_000;
    let mut stats_every_ms: u64 = 1_000;
    let mut decode_delay_ms: u64 = 0;
    let mut label = "harness".to_string();
    let mut once = false;
    let mut i = 0usize;
    while i < argv.len() {
        let flag = argv[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            argv.get(*i)
                .cloned()
                .ok_or_else(|| format!("missing value for {flag}"))
        };
        match flag {
            "--host" => host = value(&mut i)?,
            "--fingerprint" => fingerprint = Some(parse_fingerprint_hex(&value(&mut i)?)?),
            "--token" => token = Some(parse_token_hex(&value(&mut i)?)?),
            "--duration-ms" => {
                duration_ms = value(&mut i)?
                    .parse()
                    .map_err(|e| format!("bad --duration-ms: {e}"))?
            }
            "--stats-every-ms" => {
                stats_every_ms = value(&mut i)?
                    .parse()
                    .map_err(|e| format!("bad --stats-every-ms: {e}"))?
            }
            "--decode-delay-ms" => {
                decode_delay_ms = value(&mut i)?
                    .parse()
                    .map_err(|e| format!("bad --decode-delay-ms: {e}"))?
            }
            "--label" => label = value(&mut i)?,
            "--once" => once = true,
            "--help" | "-h" => {
                print_usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        i += 1;
    }
    let fingerprint = fingerprint.ok_or("--fingerprint is required (printed by host serve)")?;
    let token = token.ok_or("--token is required (printed by host serve)")?;
    Ok(Args {
        host,
        fingerprint,
        token,
        duration_ms,
        stats_every_ms,
        decode_delay_ms,
        label,
        once,
    })
}

fn emit(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

fn hash_hex(hash: Option<u64>) -> String {
    hash.map(|h| format!("{h:016x}"))
        .unwrap_or_else(|| "none".into())
}

fn fb_desc(fb: Option<&Framebuffer>) -> String {
    match fb {
        Some(f) => format!("{}x{}", f.width, f.height),
        None => "none".into(),
    }
}

struct Framebuffer {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    seq: u64,
}

impl Framebuffer {
    fn hash(&self) -> u64 {
        fnv1a64(&self.rgb)
    }
}

#[derive(Debug, Default, Clone)]
struct SessionStats {
    handshake_ok: bool,
    duration_ms: u64,
    frames_rx: u64,
    keyframes: u64,
    updates: u64,
    rects_applied: u64,
    app_bytes_rx: u64,
    seq_mismatches: u64,
    base_mismatches: u64,
    decode_errors: u64,
    protocol_errors: u64,
    keyframe_requests: u64,
    last_frame_seq: u64,
}

#[derive(Debug, Default, Clone)]
struct Totals {
    attempts: u64,
    sessions: u64,
    connect_failures: u64,
    handshake_failures: u64,
    server_errors: u64,
    frames_rx: u64,
    keyframes: u64,
    updates: u64,
    rects_applied: u64,
    app_bytes_rx: u64,
    seq_mismatches: u64,
    base_mismatches: u64,
    decode_errors: u64,
    protocol_errors: u64,
    keyframe_requests: u64,
}

impl Totals {
    fn merge(&mut self, s: &SessionStats) {
        self.frames_rx += s.frames_rx;
        self.keyframes += s.keyframes;
        self.updates += s.updates;
        self.rects_applied += s.rects_applied;
        self.app_bytes_rx += s.app_bytes_rx;
        self.seq_mismatches += s.seq_mismatches;
        self.base_mismatches += s.base_mismatches;
        self.decode_errors += s.decode_errors;
        self.protocol_errors += s.protocol_errors;
        self.keyframe_requests += s.keyframe_requests;
    }
}

#[derive(Debug, Default)]
struct Interval {
    frames: u64,
    keyframes: u64,
    updates: u64,
    rects: u64,
    app_bytes: u64,
    keyframe_requests: u64,
    decode_errors: u64,
    seq_mismatches: u64,
    base_mismatches: u64,
}

impl Interval {
    fn reset(&mut self) {
        *self = Self::default();
    }
}

enum ReadEvent {
    Bytes(Vec<u8>),
    Eof,
    Error(String),
}

enum SessionEnd {
    /// TCP connect to the host loopback failed (e.g. adb reverse not set).
    ConnectFailed(String),
    /// The host answered the handshake with an `Error` message.
    ServerError(String),
    /// A connection was established; handshake may or may not have succeeded.
    Ended {
        stats: SessionStats,
        reason: String,
        fb: Option<Framebuffer>,
        tunnel_rx: u64,
        tunnel_tx: u64,
    },
}

#[derive(Debug, Clone, Copy)]
enum Anomaly {
    SeqMismatch,
    BaseMismatch,
    DecodeError,
}

impl Anomaly {
    fn as_str(self) -> &'static str {
        match self {
            Anomaly::SeqMismatch => "seq-mismatch",
            Anomaly::BaseMismatch => "base-mismatch",
            Anomaly::DecodeError => "decode-error",
        }
    }
}

enum FrameVerdict {
    Keyframe,
    Update {
        rects: usize,
    },
    NeedKeyframe {
        reason: KeyframeReason,
        kind: Anomaly,
        detail: String,
    },
}

fn decode_png_rgb(payload: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut dec = png::Decoder::new(Cursor::new(payload));
    dec.set_transformations(png::Transformations::IDENTITY);
    let mut reader = dec.read_info().map_err(|e| format!("png header: {e}"))?;
    let need = w as usize * h as usize * 3;
    let out_size = reader
        .output_buffer_size()
        .ok_or_else(|| "png output too large".to_string())?;
    if out_size != need {
        return Err(format!(
            "png output size {out_size} != expected {need} for {w}x{h}"
        ));
    }
    let mut buf = vec![0u8; need];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("png frame: {e}"))?;
    if (info.width, info.height) != (w, h) {
        return Err(format!(
            "png dims {}x{} != rect {w}x{h}",
            info.width, info.height
        ));
    }
    if info.color_type != png::ColorType::Rgb || info.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "png format {:?}/{:?} != Rgb/Eight",
            info.color_type, info.bit_depth
        ));
    }
    if info.buffer_size() != need {
        return Err(format!(
            "png frame size {} != expected {need}",
            info.buffer_size()
        ));
    }
    Ok(buf)
}

/// Validate and apply one decoded frame to the client framebuffer.
///
/// `last_rx_seq` tracks the highest received frame seq so a gap is detected
/// even when the client is waiting for a keyframe. `awaiting_keyframe`
/// stays true until a fully decoded keyframe re-establishes the reference.
fn process_frame(
    frame: &Frame,
    fb: &mut Option<Framebuffer>,
    awaiting_keyframe: &mut bool,
    last_rx_seq: &mut u64,
) -> FrameVerdict {
    let expected = last_rx_seq.wrapping_add(1);
    if frame.seq == 0 || frame.seq != expected {
        if frame.seq > *last_rx_seq {
            *last_rx_seq = frame.seq;
        }
        *awaiting_keyframe = true;
        return FrameVerdict::NeedKeyframe {
            reason: KeyframeReason::BaseSeqMismatch,
            kind: Anomaly::SeqMismatch,
            detail: format!("expected={expected} got={}", frame.seq),
        };
    }
    *last_rx_seq = frame.seq;

    if frame.codec != CodecConfig::RegionPngRgb8 {
        *awaiting_keyframe = true;
        return FrameVerdict::NeedKeyframe {
            reason: KeyframeReason::DecodeError,
            kind: Anomaly::DecodeError,
            detail: format!("unexpected codec {:?}", frame.codec),
        };
    }

    match frame.base_seq {
        None => {
            let ru = &frame.rects[0];
            if ru.rect.x != 0
                || ru.rect.y != 0
                || ru.rect.width != frame.resolution.width
                || ru.rect.height != frame.resolution.height
            {
                *awaiting_keyframe = true;
                return FrameVerdict::NeedKeyframe {
                    reason: KeyframeReason::DecodeError,
                    kind: Anomaly::DecodeError,
                    detail: "keyframe rect does not cover frame".into(),
                };
            }
            match decode_png_rgb(&ru.payload, frame.resolution.width, frame.resolution.height) {
                Ok(rgb) => {
                    *fb = Some(Framebuffer {
                        width: frame.resolution.width,
                        height: frame.resolution.height,
                        rgb,
                        seq: frame.seq,
                    });
                    *awaiting_keyframe = false;
                    FrameVerdict::Keyframe
                }
                Err(e) => {
                    *awaiting_keyframe = true;
                    FrameVerdict::NeedKeyframe {
                        reason: KeyframeReason::DecodeError,
                        kind: Anomaly::DecodeError,
                        detail: format!("keyframe png: {e}"),
                    }
                }
            }
        }
        Some(base) => {
            let matches = match fb.as_ref() {
                Some(f) => {
                    !*awaiting_keyframe
                        && f.seq == base
                        && f.width == frame.resolution.width
                        && f.height == frame.resolution.height
                }
                None => false,
            };
            if !matches {
                *awaiting_keyframe = true;
                return FrameVerdict::NeedKeyframe {
                    reason: KeyframeReason::BaseSeqMismatch,
                    kind: Anomaly::BaseMismatch,
                    detail: format!(
                        "base={base} fb_seq={} awaiting={} fb_dims={}",
                        fb.as_ref().map(|f| f.seq).unwrap_or(0),
                        *awaiting_keyframe,
                        fb_desc(fb.as_ref())
                    ),
                };
            }

            // Decode every rect before touching the framebuffer so a failed
            // decode cannot leave a half-applied frame behind.
            let mut decoded: Vec<(&rustymirror_protocol::Rect, Vec<u8>)> =
                Vec::with_capacity(frame.rects.len());
            for ru in &frame.rects {
                match decode_png_rgb(&ru.payload, ru.rect.width, ru.rect.height) {
                    Ok(px) => decoded.push((&ru.rect, px)),
                    Err(e) => {
                        *awaiting_keyframe = true;
                        return FrameVerdict::NeedKeyframe {
                            reason: KeyframeReason::DecodeError,
                            kind: Anomaly::DecodeError,
                            detail: format!(
                                "rect {}x{}+{}+{} png: {e}",
                                ru.rect.width, ru.rect.height, ru.rect.x, ru.rect.y
                            ),
                        };
                    }
                }
            }

            let f = fb.as_mut().expect("checked fb is present");
            let stride = f.width as usize * 3;
            for (r, px) in &decoded {
                let rw = r.width as usize * 3;
                for y in 0..r.height as usize {
                    let src = y * rw;
                    let dst = (r.y as usize + y) * stride + r.x as usize * 3;
                    f.rgb[dst..dst + rw].copy_from_slice(&px[src..src + rw]);
                }
            }
            f.seq = frame.seq;
            FrameVerdict::Update {
                rects: decoded.len(),
            }
        }
    }
}

async fn run_session(args: &Args, started: Instant, deadline: Option<Instant>) -> SessionEnd {
    let tcp = match TcpStream::connect(&args.host).await {
        Ok(s) => s,
        Err(e) => return SessionEnd::ConnectFailed(e.to_string()),
    };
    let sock = match TcpDatagramSocket::new(
        tcp,
        tcp_datagram::client_local_addr(),
        tcp_datagram::server_local_addr(),
    ) {
        Ok(s) => s,
        Err(e) => return SessionEnd::ConnectFailed(format!("tunnel socket: {e}")),
    };
    let cfg = match client_config(args.fingerprint) {
        Ok(c) => c,
        Err(e) => {
            return SessionEnd::Ended {
                stats: SessionStats::default(),
                reason: format!("client config: {e}"),
                fb: None,
                tunnel_rx: sock.bytes_rx(),
                tunnel_tx: sock.bytes_tx(),
            };
        }
    };
    let endpoint = match client_endpoint(sock.clone(), cfg) {
        Ok(ep) => ep,
        Err(e) => {
            return SessionEnd::Ended {
                stats: SessionStats::default(),
                reason: format!("endpoint: {e}"),
                fb: None,
                tunnel_rx: sock.bytes_rx(),
                tunnel_tx: sock.bytes_tx(),
            };
        }
    };

    let handshake = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        let connecting = connect_tunnel(&endpoint, tcp_datagram::server_local_addr())
            .map_err(|e| format!("quic connect: {e}"))?;
        let conn = connecting
            .await
            .map_err(|e| format!("quic handshake: {e}"))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("open control stream: {e}"))?;
        write_client_message(
            &mut send,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
                pairing_token: args.token,
            },
        )
        .await
        .map_err(|e| format!("write hello: {e}"))?;
        let bytes = read_framed(&mut recv)
            .await
            .map_err(|e| format!("read hello-ack: {e}"))?
            .ok_or_else(|| "eof before hello-ack".to_string())?;
        let msg = ServerMessage::decode(&bytes).map_err(|e| format!("decode hello-ack: {e}"))?;
        Ok::<_, String>((conn, send, recv, msg))
    })
    .await;

    let (conn, mut send, recv, ack) = match handshake {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            return SessionEnd::Ended {
                stats: SessionStats::default(),
                reason: format!("handshake-failed: {e}"),
                fb: None,
                tunnel_rx: sock.bytes_rx(),
                tunnel_tx: sock.bytes_tx(),
            };
        }
        Err(_) => {
            return SessionEnd::Ended {
                stats: SessionStats::default(),
                reason: "handshake-timeout".into(),
                fb: None,
                tunnel_rx: sock.bytes_rx(),
                tunnel_tx: sock.bytes_tx(),
            };
        }
    };

    match ack {
        ServerMessage::HelloAck {
            protocol_version,
            codec,
        } => {
            if protocol_version != PROTOCOL_VERSION || codec != CodecConfig::RegionPngRgb8 {
                endpoint.close(
                    rustymirror_transport::quinn::VarInt::from_u32(2),
                    b"bad-ack",
                );
                return SessionEnd::Ended {
                    stats: SessionStats::default(),
                    reason: format!(
                        "incompatible hello-ack version={protocol_version} codec={codec:?}"
                    ),
                    fb: None,
                    tunnel_rx: sock.bytes_rx(),
                    tunnel_tx: sock.bytes_tx(),
                };
            }
        }
        ServerMessage::Error { code } => {
            endpoint.close(
                rustymirror_transport::quinn::VarInt::from_u32(1),
                b"server-error",
            );
            return SessionEnd::ServerError(format!("{code:?}"));
        }
        other => {
            endpoint.close(
                rustymirror_transport::quinn::VarInt::from_u32(2),
                b"bad-ack",
            );
            return SessionEnd::Ended {
                stats: SessionStats::default(),
                reason: format!("unexpected first server message {other:?}"),
                fb: None,
                tunnel_rx: sock.bytes_rx(),
                tunnel_tx: sock.bytes_tx(),
            };
        }
    }

    let session_start = Instant::now();
    let mut stats = SessionStats {
        handshake_ok: true,
        ..Default::default()
    };
    let mut interval = Interval::default();
    let mut fb: Option<Framebuffer> = None;
    let mut awaiting_keyframe = true;
    let mut last_rx_seq: u64 = 0;

    // Keep client-side read-ahead bounded to two messages so a slow decoder
    // backpressures the host instead of building a stale-frame queue.
    let (frame_tx, mut frame_rx) = mpsc::channel::<ReadEvent>(2);
    let mut recv = recv;
    let reader = tokio::spawn(async move {
        loop {
            match read_framed(&mut recv).await {
                Ok(Some(bytes)) => {
                    if frame_tx.send(ReadEvent::Bytes(bytes)).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = frame_tx.send(ReadEvent::Eof).await;
                    break;
                }
                Err(e) => {
                    let _ = frame_tx.send(ReadEvent::Error(e.to_string())).await;
                    break;
                }
            }
        }
    });

    let stats_period = Duration::from_millis(args.stats_every_ms.max(50));
    let mut ticker = tokio::time::interval(stats_period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await; // consume the immediate tick
    let mut period_start = Instant::now();
    let mut last_tunnel_rx = sock.bytes_rx();
    let mut last_tunnel_tx = sock.bytes_tx();
    let deadline_instant = deadline.map(tokio::time::Instant::from_std);
    let deadline_fut = async {
        match deadline_instant {
            Some(d) => tokio::time::sleep_until(d).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(deadline_fut);

    let reason_text = 'session: loop {
        tokio::select! {
            biased;
            _ = &mut deadline_fut => {
                break 'session "duration-elapsed".into();
            }
            _ = ticker.tick(), if args.stats_every_ms > 0 => {
                let interval_ms = period_start.elapsed().as_millis().max(1) as u64;
                let tunnel_rx = sock.bytes_rx();
                let tunnel_tx = sock.bytes_tx();
                let tunnel_rx_delta = tunnel_rx.saturating_sub(last_tunnel_rx);
                let tunnel_tx_delta = tunnel_tx.saturating_sub(last_tunnel_tx);
                let app_kb_s = interval.app_bytes as f64 / (interval_ms as f64 / 1000.0) / 1024.0;
                let app_mbps = interval.app_bytes as f64 * 8.0 / (interval_ms as f64 / 1000.0) / 1_000_000.0;
                let hash = fb.as_ref().map(Framebuffer::hash);
                emit(&format!(
                    "STATS label={} t_ms={} interval_ms={} frames={} keyframes={} updates={} rects={} app_bytes={} app_kb_s={app_kb_s:.1} app_mbps={app_mbps:.3} tunnel_rx_delta={tunnel_rx_delta} tunnel_tx_delta={tunnel_tx_delta} total_frames={} total_app_bytes={} total_tunnel_rx={tunnel_rx} total_tunnel_tx={tunnel_tx} fb={} seq={} hash={} decode_errors={} seq_mismatch={} base_mismatch={} keyframe_requests={} awaiting_keyframe={}",
                    args.label,
                    started.elapsed().as_millis(),
                    interval_ms,
                    interval.frames,
                    interval.keyframes,
                    interval.updates,
                    interval.rects,
                    interval.app_bytes,
                    stats.frames_rx,
                    stats.app_bytes_rx,
                    fb_desc(fb.as_ref()),
                    fb.as_ref().map(|f| f.seq).unwrap_or(0),
                    hash_hex(hash),
                    stats.decode_errors,
                    stats.seq_mismatches,
                    stats.base_mismatches,
                    stats.keyframe_requests,
                    awaiting_keyframe,
                ));
                interval.reset();
                period_start = Instant::now();
                last_tunnel_rx = tunnel_rx;
                last_tunnel_tx = tunnel_tx;
            }
            ev = frame_rx.recv() => {
                match ev {
                    Some(ReadEvent::Bytes(bytes)) => {
                        stats.frames_rx += 1;
                        stats.app_bytes_rx += bytes.len() as u64;
                        interval.frames += 1;
                        interval.app_bytes += bytes.len() as u64;
                        match ServerMessage::decode(&bytes) {
                            Ok(ServerMessage::Frame(frame)) => {
                                stats.last_frame_seq = frame.seq;
                                if args.decode_delay_ms > 0 {
                                    tokio::time::sleep(Duration::from_millis(
                                        args.decode_delay_ms,
                                    ))
                                    .await;
                                }
                                match process_frame(&frame, &mut fb, &mut awaiting_keyframe, &mut last_rx_seq) {
                                    FrameVerdict::Keyframe => {
                                        stats.keyframes += 1;
                                        interval.keyframes += 1;
                                    }
                                    FrameVerdict::Update { rects } => {
                                        stats.updates += 1;
                                        interval.updates += 1;
                                        stats.rects_applied += rects as u64;
                                        interval.rects += rects as u64;
                                    }
                                    FrameVerdict::NeedKeyframe { reason, kind, detail } => {
                                        match kind {
                                            Anomaly::SeqMismatch => {
                                                stats.seq_mismatches += 1;
                                                interval.seq_mismatches += 1;
                                            }
                                            Anomaly::BaseMismatch => {
                                                stats.base_mismatches += 1;
                                                interval.base_mismatches += 1;
                                            }
                                            Anomaly::DecodeError => {
                                                stats.decode_errors += 1;
                                                interval.decode_errors += 1;
                                            }
                                        }
                                        stats.keyframe_requests += 1;
                                        interval.keyframe_requests += 1;
                                        emit(&format!(
                                            "REQUEST_KEYFRAME label={} seq={} reason={reason:?} kind={} detail={detail:?}",
                                            args.label, frame.seq, kind.as_str()
                                        ));
                                        if let Err(e) = write_client_message(
                                            &mut send,
                                            &ClientMessage::RequestKeyframe { reason },
                                        )
                                        .await
                                        {
                                            break 'session format!("request-send-failed: {e}");
                                        }
                                    }
                                }
                            }
                            Ok(ServerMessage::Error { code }) => {
                                stats.protocol_errors += 1;
                                break 'session format!("server-error-{code:?}");
                            }
                            Ok(ServerMessage::HelloAck { .. }) => {
                                stats.protocol_errors += 1;
                                break 'session "unexpected-hello-ack".into();
                            }
                            Err(e) => {
                                stats.protocol_errors += 1;
                                break 'session format!("bad-server-message: {e}");
                            }
                        }
                    }
                    Some(ReadEvent::Eof) => {
                        break 'session "eof".into();
                    }
                    Some(ReadEvent::Error(e)) => {
                        break 'session format!("read-error: {e}");
                    }
                    None => {
                        break 'session "reader-stopped".into();
                    }
                }
            }
        }
    };

    reader.abort();
    conn.close(rustymirror_transport::quinn::VarInt::from_u32(0), b"done");
    let _ = send.finish();
    // Give quinn a moment to flush CONNECTION_CLOSE before the endpoint drops.
    tokio::time::sleep(Duration::from_millis(20)).await;
    endpoint.close(rustymirror_transport::quinn::VarInt::from_u32(0), b"done");

    stats.duration_ms = session_start.elapsed().as_millis() as u64;
    SessionEnd::Ended {
        stats,
        reason: reason_text,
        fb,
        tunnel_rx: sock.bytes_rx(),
        tunnel_tx: sock.bytes_tx(),
    }
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("rm-harness: {e}");
            print_usage();
            std::process::exit(2);
        }
    };
    let started = Instant::now();
    let deadline =
        (args.duration_ms > 0).then(|| started + Duration::from_millis(args.duration_ms));
    emit(&format!(
        "HARNESS start label={} host={} duration_ms={} stats_every_ms={} fingerprint={} token_present=true",
        args.label,
        args.host,
        args.duration_ms,
        args.stats_every_ms,
        fingerprint_hex(&args.fingerprint),
    ));

    let mut totals = Totals::default();
    let mut fatal = false;
    let mut last_fb: Option<Framebuffer> = None;
    let mut last_tunnel_rx = 0u64;
    let mut last_tunnel_tx = 0u64;
    let mut last_hash: Option<u64> = None;
    let mut last_seq = 0u64;

    loop {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        totals.attempts += 1;
        if totals.attempts > 1 {
            emit(&format!(
                "RECONNECT label={} attempt={} t_ms={}",
                args.label,
                totals.attempts,
                started.elapsed().as_millis()
            ));
        }
        match run_session(&args, started, deadline).await {
            SessionEnd::ConnectFailed(e) => {
                totals.connect_failures += 1;
                emit(&format!(
                    "CONNECT_FAIL label={} attempt={} t_ms={} error={e:?}",
                    args.label,
                    totals.attempts,
                    started.elapsed().as_millis()
                ));
            }
            SessionEnd::ServerError(e) => {
                totals.server_errors += 1;
                emit(&format!(
                    "SERVER_ERROR label={} attempt={} t_ms={} error={e:?}",
                    args.label,
                    totals.attempts,
                    started.elapsed().as_millis()
                ));
                fatal = true;
                break;
            }
            SessionEnd::Ended {
                stats,
                reason,
                fb,
                tunnel_rx,
                tunnel_tx,
            } => {
                if stats.handshake_ok {
                    totals.sessions += 1;
                } else {
                    totals.handshake_failures += 1;
                }
                totals.merge(&stats);
                let hash = fb.as_ref().map(Framebuffer::hash);
                emit(&format!(
                    "SESSION_END label={} attempt={} handshake_ok={} reason={reason:?} duration_ms={} frames={} keyframes={} updates={} rects={} app_bytes={} tunnel_rx={tunnel_rx} tunnel_tx={tunnel_tx} fb={} hash={} seq={} decode_errors={} seq_mismatch={} base_mismatch={} protocol_errors={} keyframe_requests={}",
                    args.label,
                    totals.attempts,
                    stats.handshake_ok,
                    stats.duration_ms,
                    stats.frames_rx,
                    stats.keyframes,
                    stats.updates,
                    stats.rects_applied,
                    stats.app_bytes_rx,
                    fb_desc(fb.as_ref()),
                    hash_hex(hash),
                    fb.as_ref().map(|f| f.seq).unwrap_or(0),
                    stats.decode_errors,
                    stats.seq_mismatches,
                    stats.base_mismatches,
                    stats.protocol_errors,
                    stats.keyframe_requests,
                ));
                last_seq = stats.last_frame_seq;
                if fb.is_some() {
                    last_fb = fb;
                    last_hash = hash;
                }
                last_tunnel_rx = tunnel_rx;
                last_tunnel_tx = tunnel_tx;
            }
        }
        if args.once {
            break;
        }
        let pause = match deadline {
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    break;
                }
                RETRY_DELAY.min(d - now)
            }
            None => RETRY_DELAY,
        };
        tokio::time::sleep(pause).await;
    }

    let ok = totals.sessions > 0 && !fatal && totals.protocol_errors == 0;
    emit(&format!(
        "FINAL label={} result={} attempts={} sessions={} connect_failures={} handshake_failures={} server_errors={} frames={} keyframes={} updates={} rects={} app_bytes={} seq_mismatch={} base_mismatch={} decode_errors={} protocol_errors={} keyframe_requests={} fb={} seq={last_seq} hash={} tunnel_rx={last_tunnel_rx} tunnel_tx={last_tunnel_tx} elapsed_ms={}",
        args.label,
        if ok { "ok" } else { "fail" },
        totals.attempts,
        totals.sessions,
        totals.connect_failures,
        totals.handshake_failures,
        totals.server_errors,
        totals.frames_rx,
        totals.keyframes,
        totals.updates,
        totals.rects_applied,
        totals.app_bytes_rx,
        totals.seq_mismatches,
        totals.base_mismatches,
        totals.decode_errors,
        totals.protocol_errors,
        totals.keyframe_requests,
        fb_desc(last_fb.as_ref()),
        hash_hex(last_hash),
        started.elapsed().as_millis(),
    ));
    if !ok {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustymirror_protocol::{Rect, RectUpdate, Resolution};

    fn encode_png(rgb: &[u8], w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(rgb).unwrap();
            writer.finish().unwrap();
        }
        out
    }

    fn solid(w: u32, h: u32, px: [u8; 3]) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for _ in 0..w * h {
            rgb.extend_from_slice(&px);
        }
        rgb
    }

    fn keyframe(seq: u64, w: u32, h: u32, rgb: &[u8]) -> Frame {
        Frame {
            seq,
            base_seq: None,
            timestamp_us: 1,
            resolution: Resolution::new(w, h),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![RectUpdate {
                rect: Rect::new(0, 0, w, h),
                payload: encode_png(rgb, w, h),
            }],
        }
    }

    fn update(seq: u64, base: u64, w: u32, h: u32, rect: Rect, rgb: &[u8]) -> Frame {
        Frame {
            seq,
            base_seq: Some(base),
            timestamp_us: 2,
            resolution: Resolution::new(w, h),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![RectUpdate {
                rect,
                payload: encode_png(rgb, rect.width, rect.height),
            }],
        }
    }

    #[test]
    fn keyframe_then_update_reconstructs_pixels() {
        let w = 32;
        let h = 24;
        let mut rgb = solid(w, h, [10, 20, 30]);
        let mut fb = None;
        let mut awaiting = true;
        let mut last_seq = 0;
        let k = keyframe(1, w, h, &rgb);
        assert!(matches!(
            process_frame(&k, &mut fb, &mut awaiting, &mut last_seq),
            FrameVerdict::Keyframe
        ));
        assert!(!awaiting);
        assert_eq!(fb.as_ref().unwrap().rgb, rgb);

        // Change a 6x4 rect and apply it as seq 2 / base 1.
        let rect = Rect::new(4, 5, 6, 4);
        let patch = solid(6, 4, [250, 1, 2]);
        for y in 0..4usize {
            for x in 0..6usize {
                let o = ((5 + y) * w as usize + 4 + x) * 3;
                rgb[o..o + 3].copy_from_slice(&[250, 1, 2]);
            }
        }
        let u = update(2, 1, w, h, rect, &patch);
        match process_frame(&u, &mut fb, &mut awaiting, &mut last_seq) {
            FrameVerdict::Update { rects } => assert_eq!(rects, 1),
            _ => panic!("expected update"),
        }
        assert_eq!(fb.as_ref().unwrap().rgb, rgb);
        assert_eq!(fb.as_ref().unwrap().seq, 2);
    }

    #[test]
    fn mismatches_and_bad_png_request_keyframes() {
        let w = 16;
        let h = 16;
        let mut fb = None;
        let mut awaiting = true;
        let mut last_seq = 0;
        let k = keyframe(1, w, h, &solid(w, h, [1, 2, 3]));
        assert!(matches!(
            process_frame(&k, &mut fb, &mut awaiting, &mut last_seq),
            FrameVerdict::Keyframe
        ));

        // Sequence gap.
        let gap = update(3, 2, w, h, Rect::new(0, 0, 1, 1), &solid(1, 1, [9, 9, 9]));
        match process_frame(&gap, &mut fb, &mut awaiting, &mut last_seq) {
            FrameVerdict::NeedKeyframe {
                reason: KeyframeReason::BaseSeqMismatch,
                kind: Anomaly::SeqMismatch,
                ..
            } => {}
            _ => panic!("expected seq mismatch"),
        }
        assert!(awaiting);

        // Keyframe in sequence clears awaiting.
        let k2 = keyframe(4, w, h, &solid(w, h, [4, 5, 6]));
        assert!(matches!(
            process_frame(&k2, &mut fb, &mut awaiting, &mut last_seq),
            FrameVerdict::Keyframe
        ));
        assert!(!awaiting);

        // Update referencing the wrong base.
        let wrong_base = update(5, 3, w, h, Rect::new(0, 0, 1, 1), &solid(1, 1, [7, 7, 7]));
        match process_frame(&wrong_base, &mut fb, &mut awaiting, &mut last_seq) {
            FrameVerdict::NeedKeyframe {
                reason: KeyframeReason::BaseSeqMismatch,
                kind: Anomaly::BaseMismatch,
                ..
            } => {}
            _ => panic!("expected base mismatch"),
        }
        assert!(awaiting);

        // Recover with a keyframe, then feed an undecodable rect payload.
        let k3 = keyframe(6, w, h, &solid(w, h, [8, 8, 8]));
        assert!(matches!(
            process_frame(&k3, &mut fb, &mut awaiting, &mut last_seq),
            FrameVerdict::Keyframe
        ));
        let bad = Frame {
            seq: 7,
            base_seq: Some(6),
            timestamp_us: 3,
            resolution: Resolution::new(w, h),
            codec: CodecConfig::RegionPngRgb8,
            rects: vec![RectUpdate {
                rect: Rect::new(0, 0, 4, 4),
                payload: b"not a png".to_vec(),
            }],
        };
        match process_frame(&bad, &mut fb, &mut awaiting, &mut last_seq) {
            FrameVerdict::NeedKeyframe {
                reason: KeyframeReason::DecodeError,
                kind: Anomaly::DecodeError,
                ..
            } => {}
            _ => panic!("expected decode error"),
        }
        assert!(awaiting);
        // Framebuffer was not modified by the failed update.
        assert_eq!(fb.as_ref().unwrap().rgb, solid(w, h, [8, 8, 8]));
    }

    #[test]
    fn png_header_must_match_rect() {
        let px = solid(8, 8, [1, 2, 3]);
        let payload = encode_png(&px, 8, 8);
        assert!(decode_png_rgb(&payload, 8, 8).is_ok());
        assert!(decode_png_rgb(&payload, 4, 16).is_err());
        assert!(decode_png_rgb(b"junk", 8, 8).is_err());
    }
}
