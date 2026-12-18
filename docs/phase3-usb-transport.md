# Phase 3 — Protocol + USB transport v0

Date: 2026-12-18. Status: **Phase 3 complete (personal ADB-loopback MVP).
GO for the protocol/transport slice; no production USB or LAN work in
v1.** Raw logs: [`docs/phase3-evidence/`](phase3-evidence/README.md).
This is not D4/MVP acceptance (Rune Android decode/present is Phase 4;
glass-to-glass latency and present fps are measured there/Phase 5).

## What landed

- `crates/protocol` — versioned, platform-free wire protocol v1:
  framed `Hello` / `RequestKeyframe` client messages and `HelloAck` /
  `Frame` / `Error` server messages; keyframe/update invariants; 10
  round-trip/negative tests.
- `crates/transport` — shared QUIC/TLS transport (`quinn 0.11` +
  `rustls 0.23` with the `ring` provider): SHA-256 certificate-fingerprint
  pinning, 128-bit pairing-token helpers (constant-time compare), framed
  stream read/write, and a bounded datagram-over-TCP adapter
  (`TcpDatagramSocket`) so QUIC runs over the ADB TCP tunnel unchanged.
- `crates/host` — capture/encode/serve pipeline: DXGI Output Duplication
  capture thread with `ACCESS_LOST` recreation, lossless dirty-rect PNG
  encoder (`PngMode::Auto` = fast motion updates / balanced keyframes and
  sparse updates, >60 % tile damage -> keyframe, parallel rect encode),
  session handshake + latest-only frame loop, and `serve` binary
  (loopback-only listener, one client at a time, opt-in).
- `crates/harness` — `rm-harness`, the device-side acceptance client
  (release `aarch64-linux-android` binary): connects through the ADB
  reverse tunnel, pins the host certificate, validates and decodes every
  PNG rect, checks sequencing/base_seq/dimensions, requests fresh
  keyframes on anomalies, reconnects with backoff, and prints stats plus
  a reconstructed-framebuffer FNV-1a hash that must match the host's
  `last_ref_fnv1a64`.
- `scripts/phase3-usb-accept.ps1` — orchestrates workloads, slow-client
  backpressure and reconnect scenarios; writes logs to git-ignored
  `target/phase3-evidence/`.

## Topology: `adb reverse`, not `adb forward`

The host owns the listener and the phone is the client, so the ADB
mapping is **device localhost -> host loopback**:

```text
phone process (rm-harness / later Rune client)
  -> 127.0.0.1:47000 on the phone
  -> adbd on phone (adb reverse tcp:47000 tcp:47000, UsbFfs)
  -> USB cable
  -> adbd on host
  -> 127.0.0.1:47000 on the PC (serve listener, loopback only)
```

`adb forward tcp:47000 tcp:47000` is the opposite direction
(host -> device) and does not work for this topology. The host operator
runs `adb reverse tcp:47000 tcp:47000` before starting the client.
`serve` logs this command on startup; it never binds a LAN interface,
and nothing listens until `serve` is started. One session is served at a
time; when the tunnel closes, the accept loop takes the next connection
and the next session begins with a fresh full-frame keyframe.

## Pairing decision (Phase 3 requirement)

**ADB authorization is not pairing.** Per `AGENTS.md` security rules,
this personal-MVP decision keeps authenticated pairing and mandatory TLS
rather than relaxing either:

1. **TLS certificate fingerprint pin.** `serve` generates a self-signed
   host certificate/key and prints its 64-hex SHA-256 fingerprint. The
   client accepts only a server certificate whose DER hashes to that
   pinned fingerprint (custom rustls verifier in `crates/transport`); a
   mismatch fails the TLS handshake. No general CA/PKI trust is used.
2. **128-bit pairing token in `Hello`.** `serve` generates a random
   16-byte token (printed as 32 hex chars). The client sends it in the
   first protocol message; the host compares in constant time and
   answers `Error { code: Unauthorized }` and closes on mismatch.
3. **Out-of-band copy is the personal-MVP pairing UX.** The owner copies
   the fingerprint + token printed by `serve` to launch the client (or
   into the host/client Rune UI later). By default `serve` uses a fresh
   identity and token each run; `--identity-file <path>` opts into
   persisting the certificate/key (printed fingerprint stable across
   restarts, needed for transparent reconnect across a host restart) and
   `--token <32 hex>` fixes the token for tests. An identity file
   contains a private key and must remain outside the repo (the
   acceptance script keeps it in git-ignored `target/` and deletes it).
4. **PIN/QR UI wrapper deferred to Phase 5** (host + Android Rune UI),
   using the same token + certificate-pin crypto. No unauthenticated
   host is connectable; TLS is required on every stream.

The ADB USB-debugging authorization prompt is only a dev-link
prerequisite on the owner's phone (the ADB reverse mapping cannot be
installed without it), not authentication of a RustyMirror peer.

Covered by tests: wrong pairing token returns `Unauthorized`
(`crates/host/src/session.rs`), wrong certificate fingerprint is rejected
before a session can start (`crates/transport/src/lib.rs`).

## Wire protocol v1 (`crates/protocol`)

All integers are little-endian. Every message is framed as
`u32 body_len | u8 kind | body[body_len - 1]`; `body_len` counts the kind
byte plus the body and must be `1..=16 MiB` (`MAX_MESSAGE_BYTES`).
`PROTOCOL_VERSION = 1`; incompatible changes bump the version and require
updating this crate/tests before either end consumes them.

| Direction | Kind | Body |
|---|---|---|
| client -> host | `0x01 Hello` | `version: u32`, `pairing_token: [u8; 16]` |
| client -> host | `0x02 RequestKeyframe` | `reason: u8` (`Resync=1`, `BaseSeqMismatch=2`, `DecodeError=3`) |
| host -> client | `0x81 HelloAck` | `version: u32`, `codec: u8` (`1 = RegionPngRgb8`) |
| host -> client | `0x82 Frame` | frame body below |
| host -> client | `0x83 Error` | `code: u8` (`VersionMismatch=1`, `Protocol=2`, `Unauthorized=3`) |

Frame body:

```text
seq: u64 | has_base: u8 (0|1) | [base_seq: u64 if has_base==1]
timestamp_us: u64 | width: u32 | height: u32
codec: u8 (= 1, RegionPngRgb8) | rect_count: u32
rect_count * { x: u32, y: u32, width: u32, height: u32,
               payload_len: u32, payload: [u8; payload_len] }
```

Invariants enforced by `Frame::validate` on encode/decode:

- resolution and every rect are non-zero; rect `x+width`, `y+height`
  stay in bounds (checked adds); at most `MAX_RECTS = 4096` rects;
  payloads are non-empty.
- `base_seq == None` is a keyframe: exactly one rect covering the whole
  resolution (`0,0,width,height`).
- `base_seq == Some(b)` is a dirty-rect update applying to the previous
  reconstructed frame whose `seq == b`; non-empty rect list and
  `seq != b`.

`timestamp_us` is the host capture time in microseconds since the Unix
epoch. Each rect payload is an 8-bit RGB PNG of exactly the rect's
dimensions; codec config `RegionPngRgb8` is the only v1 codec (D2
verdict). The harness additionally checks PNG format RGB/eight-bit, exact
dimensions, and applies rects to its retained framebuffer only after
every rect in the update decoded successfully. A sequence gap or
`base_seq` mismatch, undecodable PNG, or out-of-range frame triggers
`RequestKeyframe` with the corresponding reason.

## Transport details (`crates/transport`)

- **QUIC/TLS:** `quinn 0.11`, `rustls 0.23` with the `ring` crypto
  provider (chosen so `aarch64-linux-android` cross-compilation is
  straightforward), ALPN `rustymirror/1`, QUIC server name
  `rustymirror`. One bidirectional stream carries the framed protocol
  messages; `Hello` must be the first client message.
- **TCP tunnel adapter:** ADB only forwards TCP streams, so
  `TcpDatagramSocket` implements quinn's `AsyncUdpSocket` over a TCP
  stream using `u32 BE length | datagram` framing. Two directions are
  independent, each with a bounded 512-datagram queue (`WouldBlock`
  propagates backpressure to quinn); synthetic addresses are host
  `127.0.0.1:47000`, client `127.0.0.1:47001`. A new accepted tunnel
  creates a fresh QUIC endpoint/connection; a cable pull or host exit
  surfaces as a stream/connection error rather than stale state.
- **Config:** keep-alive off, idle timeout off (a static screen emits no
  transport chatter; liveness is tied to the ADB TCP tunnel closing),
  `stream_receive_window = 4 MiB`, `send_window = 8 MiB`. Handshake
  steps have 5 s timeouts; `Unauthorized`/`VersionMismatch` flush and
  close with a small delay.

## Host pipeline and backpressure

- DXGI capture thread publishes only the newest snapshot through a
  single-slot `tokio::sync::watch`; `DXGI_ERROR_ACCESS_LOST` recreates
  duplication and emits immediately afterwards.
- Session `frame_loop` encodes at most one frame at a time on a blocking
  worker, then `write_all` awaits QUIC flow control before selecting the
  next newest snapshot. Captures arriving while an encode/send is in
  flight overwrite the watch slot and are counted as `superseded` (never
  queued). If diffing against the last **sent** reference finds no
  changed pixels, nothing is sent and `identical_skipped` increments.
- Client read-ahead is bounded (`mpsc(2)` in the harness) and the
  optional per-frame decode delay makes the slow-consumer test real.
- Auto PNG policy: motion updates (large dirty area or >8 rects) use
  PNG fastest; sparse/static updates and keyframes use balanced PNG;
  >60 % dirty tiles or reference loss/resync forces a full-frame
  keyframe. Rect encoding is parallel across host cores.

## Real-USB acceptance results

Measured 2026-12-18 on the docked Redmi Note 12 Turbo over
`adb reverse tcp:47000 tcp:47000` (`UsbFfs`), virtual display
`\\.\DISPLAY17` 2400x1080, release host `serve.exe` and release Android
`rm-harness`. Raw logs in `docs/phase3-evidence/`.

### Workloads (36 s: static-editor, terminal, scroll, fullscreen, static tail)

Host summary and harness `FINAL` agree:

| Metric | Host `serve` | Harness `rm-harness` |
|---|---:|---:|
| Duration | 36,003 ms | 36,003 ms |
| Frames | 715 (167 keyframes, 548 updates) | 715 (167 keyframes, 548 updates) |
| Rects | 7,694 sent | 7,527 update rects applied |
| App/wire bytes | 184,646,297 B | 184,646,297 B |
| Tunnel bytes (rx/tx) | 190,495,247 tx, 210,665 rx | 190,495,287 rx, 210,665 tx |
| Encode time | 5,641.008 ms total, 236.399 ms max (7.89 ms/frame avg) | - |
| PNG compression | 398 balanced, 317 fast | - |
| Skipped duplicates / superseded | 17 / 0 | - |
| Errors / keyframe requests | 0 / 0 | 0 / 0 |
| Final framebuffer | `last_ref_fnv1a64=5f33c6359815b70a`, 2400x1080 | `hash=5f33c6359815b70a`, `result=ok` |

Per-second `STATS` highlights:

- **Static editor (with blinking caret):** after the initial keyframe
  (1,224,500 B) and the editor-appearance keyframe (112,915 B), the only
  changes were caret-blink dirty rects at **184-379 B/s** (1-2 frames/s).
  Two consecutive full 1 s intervals (`t_ms=9053`, `t_ms=10054`, while
  the screen was unchanged between workloads) logged **0 frames, 0 app
  bytes, `tunnel_rx_delta=0`, `tunnel_tx_delta=0`** — static screen is
  exactly zero packets at the application and tunnel counters.
- **Terminal:** opening keyframes 1,274,113 B, then steady
  21-25 frames/s and 3.2-10.7 MB/s (up to 87.4 Mbps) during output.
- **Scroll:** steady intervals 49-54 frames/s, 18.4-22.7 MB/s app data
  (146.9-182.0 Mbps); peak app bytes 22,268,300 in 979 ms and peak
  tunnel `rx_delta` 23,226,845 in 979 ms (~23.7 MB/s), right at the
  measured USB 2.0 host->phone budget of ~24 MB/s. This records the
  Phase 2 budget against real USB: lossless dirty-rect PNG fits, but
  with essentially no headroom during fast scroll at 2400x1080, and
  measured scroll throughput is ~49-54 fps in these 1 s buckets rather
  than a comfortable 60 fps. Flag for Phase 4/5 optimization (parallel
  balanced encoding / encode policy); do not treat as D4 fps sign-off.
- **Fullscreen:** 38-41 frames/s steady, but each full-screen solid
  colour change is a tiny PNG keyframe (~10 KB), so only 380-410 KB/s
  (3.1-3.4 Mbps) once the workload is running. The switch into
  fullscreen added 13.1 MB over 34 frames (1 keyframe + 33 updates); the
  switch back to the static tail added 1.35 MB over 4 frames.
- **Totals:** 184.6 MB app data and 190.5 MB tunnel bytes over 36 s
  (~5.1 MB/s average, 3.2 % tunnel overhead). All 715 frames were
  decoded and applied by the harness with 0 decode/sequence/base/protocol
  errors and matching final hash.

### Backpressure (slow client)

Same scroll workload for 18 s with the harness adding 40 ms/frame decode
delay (`--decode-delay-ms 40`):

| Metric | Host `serve` | Harness |
|---|---:|---:|
| Duration / frames | 18,004 ms / 155 (4 keyframes, 151 updates) | 17,996 ms / 155 |
| Rects | 2,582 sent | 2,578 update rects applied |
| App bytes / tunnel tx | 58,034,102 B / 59,869,778 B | 58,034,102 B / 59,869,818 B rx |
| Stale captures coalesced | `superseded=226` | - |
| Duplicate captures skipped | `identical_skipped=8` | - |
| Encode time | 1,093.537 ms total, 268.109 ms max | - |
| Errors / final hash | 0, `last_ref_fnv1a64=5f33c6359815b70a` | 0, `hash=5f33c6359815b70a` |

The slow decoder ran at ~8.6 fps while the host kept only the newest
capture: 226 stale captures were superseded in the watch slot instead of
accumulating a latency queue, and the reconstructed final frame still
matched pixel-for-pixel (hash). No sequence gaps or errors.

### Reconnect (tunnel/host restart)

`serve` session 1 was killed and `adb reverse --remove tcp:47000` was run
(the mapping removal alone leaves an established forwarded socket alive,
so killing the listener is what tears down the active session);
`serve` was restarted with `--identity-file` + the same token (stable
fingerprint `4943d0fdcea09c7f522f761f1bfa53c2987fd358f08865c8588f3d7b7905f259`),
then the reverse mapping was restored:

- Harness session 1 ended cleanly with
  `reason="read-error: stream read: connection lost"` at 4,352 ms
  (79 frames), then retried every ~200 ms: 19 `CONNECT_FAIL
  ... "Connection refused"` attempts while the host listener was down.
- Attempt 21 connected after the listener + reverse mapping returned;
  `handshake_ok=true` with the same pinned fingerprint, session 2 ran
  15,473 ms and received 92 frames (82 keyframes, 10 updates, 3,354,708
  app bytes), fresh keyframe first, zero errors.
- `FINAL result=ok attempts=21 sessions=2 connect_failures=19
  handshake_failures=0 server_errors=0 frames=171 ... hash=5f33c6359815b70a`
  matched host session 2 `last_ref_fnv1a64=5f33c6359815b70a`. No crash,
  no stale frame after reconnect.

Reconnect mid-session with the cable physically unplugged (rather than
host kill) exercises the same connection-lost/reverse-mapping-return
path in the harness; Phase 5 adds the Rune UI "disconnected/reconnecting"
state and full soak test.

## Gates and reproducibility

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python scripts/check_rune_pins.py --rune-manifest scripts/rune-Cargo.toml
```

All pass (protocol 10 tests, transport 6, host lib 8 + host
placeholder 1, harness 3, android placeholder 1). Rune pins agree at rev
`9cb186d3d0744695eef1c5d03d308a0878cbb1f7` with zero unused-patch
warnings.

Android harness cross-compile (NDK 27.1.12297006):

```powershell
$ndk = "$env:LOCALAPPDATA\Android\Sdk\ndk\27.1.12297006\toolchains\llvm\prebuilt\windows-x86_64\bin"
$env:CC_aarch64_linux_android = "$ndk\aarch64-linux-android21-clang.cmd"
$env:AR_aarch64_linux_android = "$ndk\llvm-ar.exe"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = "$ndk\aarch64-linux-android21-clang.cmd"
cargo build --release -p rustymirror-harness --target aarch64-linux-android --bin rm-harness
```

Full real-USB acceptance (needs the phone attached, USB debugging
authorized, and `-Serial` set to its ADB serial):

```powershell
cargo build --release -p rustymirror-host --bin serve
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\phase3-usb-accept.ps1 -Serial e3e6b6e3 -Push
```

## Limitations and next (Phase 4)

- `rm-harness` is a device-side validator, not the product client. Phase
  4 still has to present the decoded framebuffer with Rune/wgpu at 1:1 or
  integer scale, measure PNG decode + present cost on the phone, and feed
  the D3 remainder (MediaCodec is not used by this lossless PNG path).
- Glass-to-glass latency, 60 fps sustained present and a 10 min soak are
  D4/Phase 5 measurements. Phase 3 only proves protocol, transport over
  the real USB ADB tunnel, decode correctness, backpressure behaviour and
  static-idle zero packets.
- Lossless dirty-rect PNG at 2400x1080 already reaches the measured
  ~24 MB/s USB 2.0 budget during scroll (peak ~23.7 MB/s tunnel) with
  ~50-54 fps buckets; Phase 4 should optimize encode policy/parallel
  balanced encoding before claiming the D4 ≥60 fps bar.
- Manual `adb reverse` setup and manual fingerprint/token copy are
  personal-MVP conveniences; Phase 5 host UI should surface viewer state
  and pairing (PIN/QR wrapper), and D5 production USB (or LAN fallback)
  remains deferred until a distribution decision.
