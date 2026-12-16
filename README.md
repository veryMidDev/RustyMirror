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

## Development environment

Target dev machine: **Windows 10/11 x64** host PC + one Android phone
(Redmi Note 12 Turbo, USB-attached). Linux/macOS hosts are non-goals.

### Host (required)

| Need | Detail |
|---|---|
| Rust | `rustup`; the toolchain is pinned by `rust-toolchain.toml` (1.99.1, MSVC target, with `clippy` + `rustfmt`) and installs itself on first `cargo` run |
| MSVC linker | Visual Studio 2022 Build Tools with the **Desktop development with C++** workload (includes the Windows SDK): `winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`. Accept the UAC prompt — declining it fails with exit 1602 |
| Git | Any recent Git for Windows |

**Build from PowerShell / a Developer prompt, not Git Bash.** Git Bash
puts GNU `link` ahead of MSVC `link.exe` on `PATH`, and builds fail
with `link: extra operand ...`.

```powershell
cargo check
cargo test
cargo clippy --workspace --all-targets -- -D warnings   # CI gate
cargo fmt --check                                       # CI gate
# headless UI checks (no display needed)
cargo run -p rustymirror-host -- --snap target/shot.png --scene on
cargo run -p rustymirror-host -- --tree target/tree.json
```

The first build compiles Rune and wgpu from git and takes several
minutes; later builds are incremental. **Use `--release` for anything you
measure** (e.g. the capture spike) — debug builds are far too slow for
per-pixel work and distort FPS numbers.

### Android client (only for `crates/android`)

Versions used so far (`docs/D3-android.md`): `platforms;android-35`,
`build-tools;35.0.0`, NDK `30.0.16248370`, JDK 21, `kotlinc` 2.5.0, plus
`rustup target add aarch64-linux-android` and Rune's CLI at the pinned
rev. Set `ANDROID_HOME`, `ANDROID_NDK_HOME` and `JAVA_HOME`, and put
`adb` (platform-tools) on `PATH`.

```powershell
rune android build --manifest-path crates/android/Cargo.toml --abi arm64-v8a
adb install -r target/android/rustymirror-android/<apk>
adb forward tcp:47000 tcp:47000      # USB dev link: phone loopback → host
```

On the phone: enable Developer options → **USB debugging** and, on
HyperOS/MIUI, **Install via USB** (otherwise `INSTALL_FAILED_USER_RESTRICTED`).

### Virtual display (host capture work, D1)

The product needs a *virtual* monitor at the phone's native
**2400×1080 @ 60 Hz** (landscape). Phase 1 uses the open-source,
MIT-licensed, release-signed
[Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver)
(UMDF IDD) — no test-signing or reboot needed. Setup, the exact
`vdd_settings.xml` mode, signature check, uninstall steps and measured
results are in [`docs/D1-capture.md`](docs/D1-capture.md). Installing it
needs an elevated prompt and adds a display adapter to your PC; skip it
if you only work on non-capture code.

Capture check once a virtual display exists:

```powershell
cargo build --release -p rustymirror-host --bin capture_spike
target\release\capture_spike.exe --output 2 --seconds 10 --out target/capture
```

Dumped PNGs show your real desktop; `target/` is git-ignored — never
commit them.

D1's "loads reliably" half is one command — run it after a reboot, after
sleep/resume, or after restarting the adapter (`-CycleDevice`, elevated):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/d1-verify.ps1
```

### Conventions

- Rune dependency and all `[patch.crates-io]` entries share one git
  `rev`; verify bumps with `python scripts/check_rune_pins.py
  --rune-manifest scripts/rune-Cargo.toml` and expect zero
  `Patch ... was not used` warnings.
- `unsafe` is denied workspace-wide; spike code that needs Win32/COM
  opts in per file (`#![allow(unsafe_code)]`).
- Code questions: this repo is CodeGraph-indexed
  (`codegraph init`; `.codegraph/` is git-ignored).
- Contributor/agent rules: [`AGENTS.md`](AGENTS.md); phases and gates:
  [`TODO.md`](TODO.md).

## Status

Phase 0 is closed and Phase 1 (host capture) is in progress: DXGI
capture and a signed virtual display at 2400×1080 are measured in
`docs/D1-capture.md`; the D1 reliability check is still open.

Phase 0 scaffold landed: Cargo workspace (`crates/protocol`, `host`,
`android`, `platform`), Rune pinned by git rev, placeholder Rune
windows with headless `--snap`/`--tree` checks and Runtime tests, CI
gate (`fmt`/`clippy`/`test`). Device census measured over adb (see
`docs/phase0-census.md`); the Rune-Android spike (D3) is a GO — see
`docs/D3-android.md`. Design tracked in
[`TODO.md`](TODO.md);
working rules for contributors/agents in [`AGENTS.md`](AGENTS.md).

## Non-goals (v1)

WAN/internet streaming, multi-client, audio, iOS/Linux hosts.
Input forwarding (keyboard/touch → host) is Phase 6, after display-only MVP.
