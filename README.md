# RustyMirror

Rust-first remote display for coding: a Windows host mirrors a virtual
monitor to an Android client **over USB** (LAN is a secondary fallback),
tuned for **crisp text** — terminals, editors, diffs — over motion
smoothness.

Both ends are Rust, both UIs are [Rune](https://github.com/anomalyco/rune)
(GPU-rendered native UI, pinned by git rev — see `AGENTS.md`):

- **Host** (Windows 10/11): captures a (virtual) display, encodes it,
  serves it over the USB cable.
- **Android client**: connects over USB, decodes the stream, presents it
  1:1 so code stays legible.

## Why text-first changes the design

General screen-sharing (4:2:0 hardware H.264/HEVC) smears coloured text:
subsampled chroma destroys ClearType fringes and syntax-highlight edges.
RustyMirror optimizes, in order:

1. **No resampling blur** — host renders at the client's native resolution;
   client presents at 1:1 or integer scale, never arbitrary-fit.
2. **4:4:4 / lossless for static content** — codec choice is decided by
   measured text legibility (see `TODO.md`, Phase 2 spike), not by habit.
3. **Dirty-region updates** — a static terminal costs ~0 bandwidth and
   stays pixel-stable; only changed rectangles are sent.
4. **Low latency on USB** — stale frames are dropped, never queued.
5. **Bandwidth headroom where it matters** — a wired USB link carries far
   more than Wi-Fi, with none of the jitter; the Phase 2 codec spike
   budgets against *measured* USB throughput, so lossless stays on the
   table.

## Architecture (target)

```mermaid
flowchart LR
  subgraph Host["Windows host (Rust + Rune UI)"]
    VD["Virtual monitor<br/>(IDD driver)"] --> CAP["Capture<br/>DXGI Duplication / WGC"]
    CAP --> ENC["Encode<br/>4:4:4 / lossless, dirty rects"]
    UI1["Rune tray/window UI"] --- CAP
  end
  ENC -->|"USB (primary) · QUIC/TLS<br/>LAN fallback"| DEC["Decode<br/>HW MediaCodec → wgpu"]
  subgraph Android["Android client (Rust + Rune UI)"]
    DEC --> VIEW["Present 1:1 / integer scale<br/>pan · pinch-zoom"]
  end
  DISC["USB attach (primary)<br/>mDNS + PIN/QR (LAN fallback)"] -.-> Host
  DISC -.-> Android
```

## Connection: USB first

- **MVP link:** USB cable with the stream tunnelled over ADB-forwarded
  loopback (`adb forward`) — QUIC/TLS runs unchanged on a localhost
  socket; no Wi-Fi jitter, no network configuration.
- **Production link (gate D5, see `TODO.md`):** ADB needs developer
  mode, so it is not shippable to normal users. Candidates: USB
  tethering (RNDIS/NCM — an IP link, QUIC unchanged) or Android Open
  Accessory bulk endpoints (no IP, custom framing). Decided by spike
  before packaging (Phase 7), not by preference.
- **LAN fallback:** same protocol over QUIC with mDNS discovery, for
  when no cable is available. Secondary by design.

## Status

Phase 0 scaffold landed: Cargo workspace (`crates/protocol`, `host`,
`android`, `platform`), Rune pinned by git rev, placeholder Rune
windows with headless `--snap`/`--tree` checks and Runtime tests, CI
gate (`fmt`/`clippy`/`test`). Device census measured over adb (see
`docs/phase0-census.md`); the Phase 0 Rune-Android spike (D3) still
awaits Android SDK/NDK — see `docs/D3-android.md`. Design tracked in
[`TODO.md`](TODO.md);
working rules for contributors/agents in [`AGENTS.md`](AGENTS.md).

## Non-goals (v1)

WAN/internet streaming, multi-client, audio, iOS/Linux hosts.
Input forwarding (keyboard/touch → host) is Phase 6, after display-only MVP.
