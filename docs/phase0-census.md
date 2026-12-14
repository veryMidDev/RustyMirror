# Phase 0 census (partial) + pre-registered Phase 2 kill thresholds

Date: 2026-12-14. Status: **PARTIAL — device measured via adb; two
items remain**: measured USB throughput and the scrcpy comparison
capture. Docked orientation is settled by owner assumption (see
below). Host-side facts below are measured on this machine; phone
facts are measured on the real Redmi Note 12 Turbo over adb.
Thresholds below were registered before any of this data existed, so
the benchmark cannot move them.

## Host (measured 2026-12-14)

- OS: Windows 11 Home, `x86_64-pc-windows-msvc`, rustc/cargo 1.99.1
  (pinned in `rust-toolchain.toml`).
- GPU: NVIDIA GeForce RTX 3070 Ti, driver 32.0.16.1088. Rune headless
  `--snap` picks it via wgpu/DX12. A "SudoMaker Virtual Display Adapter"
  is also present on this PC — noted only; it is **not** an evaluation
  of the D1 driver question (source/license/trust still to record in
  Phase 1).
- Candidate encoder path: NVENC on the RTX 3070 Ti, to be *verified* in
  the Phase 2 matrix (H.264 High 4:4:4 Predictive lossless, HEVC
  lossless, AV1 HW/SW). No encoder capability is claimed yet.

## Device (measured 2026-12-14 via adb)

adb 1.0.41 (platform-tools 37.0.3, installed to
`%LOCALAPPDATA%\Android\platform-tools`, on user PATH). Device:
`e3e6b6e3`, `product:marble model:23049RAD8C device:marble`
(Redmi Note 12 Turbo), Android 15 / API 35, SoC SM7475 (QTI).

- Display: physical **1080×2400**, density 440 (a user override of
  1080×2316 @ 450 is currently active — `wm size`/`wm density`).
  120 Hz active (60/90/120 modes supported).
- Orientation at measurement: `ROTATION_0` (portrait), auto-rotate on.
- **Docked orientation: landscape (owner assumption, 2026-12-14)** —
  the phone docks landscape at the desk, so the virtual display and
  all Phase 2 benchmarking use landscape phone-native resolution
  **2400×1080**. (adb cannot see the desk; this is the owner's stated
  assumption, recorded as such rather than a measurement. If daily
  use proves portrait, revisit before Phase 2 results are judged —
  changing it after benchmarking would invalidate comparisons.)
- USB: `sys.usb.config=adb`. Throughput not yet measured (Phase 2/3
  budget input).

### MediaCodec decoder dump (`dumpsys media.player`, 2026-12-14)

Headline: **no 4:4:4 or lossless profile is exposed by any decoder**
(HW or SW) in this dump, and every listed colour format is YUV420*
or Surface. Details per format:

| Format | HW decoders | Profiles exposed (HW) | 4:4:4? |
|---|---|---|---|
| H.264 (`video/avc`) | `c2.qti.avc.decoder{.low_latency,.secure}` | Baseline, ConstrainedBaseline, Main, High, ConstrainedHigh (≤6.1) | **No High 4:4:4 Predictive** |
| HEVC (`video/hevc`) | `c2.qti.hevc.decoder{.low_latency,.secure}` | Main, MainStill, Main10, Main10HDR10, Main10HDR10Plus (≤6.1) | **No Main 4:4:4 / RExt** |
| VP9 | `c2.qti.vp9.decoder` (+variants) | Profile 0, 2, 2HDR, 2HDRPlus | **No profile 1 (4:4:4)** |
| AV1 (`video/av01`) | none — SW only (`dav1d`, `c2.android.av1`) | SW: Main8/Main10 | No HW AV1 decode at all |
| Dolby Vision | `c2.dolby.decoder.hevc` | DVHE profiles | n/a |

Caveats, honestly: this is the registered-profile dump, not a
configure test. Whether QTI's decoder silently accepts an unlisted
4:4:4 profile (profile 244) must be *tested* in Phase 2 (`TODO.md`
already requires real-device testing, not assumption). But on dump
evidence, the expected outcome is that **MediaCodec cannot carry
4:4:4/lossless on this phone**, which pushes Phase 2 toward the
region-codec fallback (dirty rects losslessly) + 4:2:0-with-evidence
or software decode — decision stays with the Phase 2 matrix.

## scrcpy legibility failure (one sentence, measurement PENDING)

> At phone-native resolution, scrcpy's default 4:2:0 H.264 stream is
> not pixel-exact on coloured terminal text — chroma subsampling
> alters coloured glyph edges versus the lossless source frame.

This sentence is finalised only after a scrcpy comparison capture on
this device; until then it is a hypothesis, not a measurement.

## Pre-registered Phase 2 kill thresholds (registered 2026-12-14)

Judge every codec in the Phase 2 matrix against **all** of these at
phone-native resolution in docked orientation (**2400×1080
landscape**, per the owner assumption above; panel physical res
1080×2400 measured); no partial credit (see `TODO.md` D2):

| # | Threshold | Source |
|---|---|---|
| 1 | Static coloured text pixel-exact: max abs channel difference 0 vs source | D4 bar |
| 2 | Glass-to-glass latency over USB ≤ 50 ms (scrolling terminal) | D4 bar |
| 3 | Scroll ≥ 60 fps sustained at phone-native res | D4 bar |
| 4 | Encode + decode combined ≤ 16.7 ms per frame | 60 fps frame budget |
| 5 | Bytes per scroll frame ≤ measured USB throughput (MB/s) ÷ 60 | link budget (throughput TBD) |
| 6 | Idle bandwidth ≈ 0: ≤ 10 KiB total over a 10 s static screen | quality rule |

A codec missing any row fails the D2 gate. 4:2:0 may ship only if it
passes row 1 on the measured captures (expected: it will not).
