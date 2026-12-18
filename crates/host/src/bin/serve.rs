//! RustyMirror host server (Phase 3 USB transport v0).
//!
//! Captures one Windows output through DXGI Output Duplication, encodes
//! lossless dirty-region PNG frames (D2 policy), and serves the newest
//! frame to one client at a time over QUIC/TLS on `127.0.0.1:<port>`.
//!
//! The phone reaches that loopback listener through the USB cable with
//! `adb reverse tcp:47000 tcp:47000` (device localhost:47000 → host
//! localhost:47000). The listener is loopback-only and opt-in: nothing
//! binds until this binary is started. When the tunnel closes (client
//! exit, cable pull) the accept loop takes the next connection, and the
//! next session starts with a fresh keyframe.
//!
//! Usage:
//!   cargo run --release -p rustymirror-host --bin serve -- [options]
//! Options:
//!   --port <u16>             loopback port (default 47000)
//!   --output <u32>           DXGI output index, see --list-outputs (default 0)
//!   --png-mode <mode>        auto | balanced | fast (default auto)
//!   --token <32 hex chars>   fixed pairing token (default: fresh random)
//!   --identity-file <path>   reuse/create the TLS identity (stable fingerprint)
//!   --once                   exit after one client session
//!   --list-outputs           list DXGI outputs and exit

use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustymirror_host::capture;
use rustymirror_host::encode::{PngMode, Snapshot};
use rustymirror_host::session::{SessionParams, run_tunnel};
use rustymirror_protocol::PAIRING_TOKEN_LEN;
use rustymirror_transport as transport;
use tokio::net::TcpListener;
use tokio::sync::watch;

struct Args {
    port: u16,
    output: u32,
    png_mode: PngMode,
    token: Option<[u8; PAIRING_TOKEN_LEN]>,
    identity_file: Option<String>,
    once: bool,
    list_outputs: bool,
}

fn print_usage() {
    eprintln!(
        "usage: serve [--port 47000] [--output N] [--png-mode auto|balanced|fast]\n\
         \x20            [--token <32-hex>] [--identity-file PATH] [--once] [--list-outputs]\n\
         \n\
         Pairing (personal ADB MVP): copy the printed fingerprint + token into\n\
         the client; the TLS certificate is pinned by SHA-256 fingerprint and\n\
         the token is verified in Hello. Run `adb reverse tcp:47000 tcp:47000`\n\
         on this PC so the phone's localhost:47000 reaches this listener.\n\
         --identity-file keeps the certificate (and printed fingerprint) across\n\
         restarts; the file contains the private key and must stay private."
    );
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut args = Args {
        port: 47000,
        output: 0,
        png_mode: PngMode::Auto,
        token: None,
        identity_file: None,
        once: false,
        list_outputs: false,
    };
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
            "--port" => {
                args.port = value(&mut i)?
                    .parse()
                    .map_err(|e| format!("bad --port: {e}"))?
            }
            "--output" => {
                args.output = value(&mut i)?
                    .parse()
                    .map_err(|e| format!("bad --output: {e}"))?
            }
            "--png-mode" => {
                args.png_mode = value(&mut i)?.parse::<PngMode>()?;
            }
            "--token" => {
                args.token = Some(transport::parse_token_hex(&value(&mut i)?)?);
            }
            "--identity-file" => {
                args.identity_file = Some(value(&mut i)?);
            }
            "--once" => args.once = true,
            "--list-outputs" => args.list_outputs = true,
            "--help" | "-h" => {
                print_usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        i += 1;
    }
    if args.port == 0 {
        return Err("--port must be non-zero".into());
    }
    Ok(args)
}

fn main() {
    if let Err(e) = run() {
        eprintln!("[serve] error: {e}");
        std::process::exit(2);
    }
}

fn emit(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    if args.list_outputs {
        for (index, name, width, height) in capture::list_outputs()? {
            println!("output #{index}: {name} {width}x{height}");
        }
        return Ok(());
    }

    let token = match args.token {
        Some(t) => t,
        None => transport::random_pairing_token().map_err(|e| e.to_string())?,
    };
    let identity = match &args.identity_file {
        Some(path) => {
            let file = std::path::Path::new(path);
            if file.exists() {
                let text =
                    std::fs::read_to_string(file).map_err(|e| format!("read {path}: {e}"))?;
                let id = transport::decode_identity(&text)?;
                emit(&format!("SERVE identity_file={path} action=loaded"));
                id
            } else {
                let id = transport::generate_identity()?;
                if let Some(parent) = file.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("create {}: {e}", parent.display()))?;
                }
                std::fs::write(file, transport::encode_identity(&id))
                    .map_err(|e| format!("write {path}: {e}"))?;
                emit(&format!("SERVE identity_file={path} action=created"));
                id
            }
        }
        None => transport::generate_identity()?,
    };
    let fingerprint = transport::fingerprint_hex(&identity.fingerprint());
    let server_config = transport::server_config(&identity).map_err(|e| e.to_string())?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;

    runtime.block_on(async move {
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], args.port));
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| format!("bind {bind_addr} (loopback only): {e}"))?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;

        let (snapshot_tx, snapshot_rx) = watch::channel::<Option<Arc<Snapshot>>>(None);
        let stop = Arc::new(AtomicBool::new(false));
        let capture_thread = capture::spawn_capture_thread(args.output, snapshot_tx, stop.clone());
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let params = SessionParams {
            server_config,
            pairing_token: token,
            png_mode: args.png_mode,
        };

        emit(&format!(
            "SERVE listening={local} output={} png_mode={:?}",
            args.output, args.png_mode
        ));
        emit(&format!("SERVE fingerprint={fingerprint}"));
        emit(&format!("SERVE token={}", transport::token_hex(&token)));
        emit("SERVE pairing=adb-authorization+tls-cert-pin+hello-pairing-token (personal MVP, see TODO.md Phase 3)");
        emit(&format!(
            "SERVE tunnel_step=on this PC run: adb reverse tcp:{} tcp:{}",
            args.port, args.port
        ));

        let mut session_index = 0u64;
        loop {
            match listener.accept().await {
                Ok((stream, peer)) => {
                    session_index += 1;
                    let started = Instant::now();
                    emit(&format!(
                        "SERVE accept session={session_index} peer={peer}"
                    ));
                    let outcome = run_tunnel(
                        stream,
                        params.clone(),
                        snapshot_rx.clone(),
                        shutdown_rx.clone(),
                    )
                    .await;
                    emit(&format!(
                        "SERVE session={session_index} wall_ms={} {}",
                        started.elapsed().as_millis(),
                        outcome.summary()
                    ));
                    if args.once {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("[serve] accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }

        stop.store(true, Ordering::Release);
        let _ = capture_thread.join();
        Ok(())
    })
}
