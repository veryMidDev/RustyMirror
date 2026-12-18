# D2 — Encode-for-text codec spike (Phase 2)

Date: 2026-12-18. Status: **closed — verdict GO for a lossless
dirty-region (PNG) codec as the v1 default; no video codec in v1.**
Raw measurements: `docs/phase2-evidence/` (`results.csv`,
`device-probe.txt`, `pngbench.txt`). Harness:
`crates/host/src/bin/encode_bench.rs`, workloads:
`scripts/phase2-workloads.ps1`, device probes:
`scripts/phase2-device-probe/{CodecProbe,PngBench}.java`.

## Verdict (D2)

- **Default codec: lossless dirty-region codec (PNG/DEFLATE).** The host
  pixel-diffs each captured frame against the last sent frame (never
  trusting DXGI dirty rects, which over-report on solid fills and miss
  idle duplicates), groups changed 32×32 tiles into merged rectangles,
  and PNG-encodes each rectangle in Rust. Unchanged frames send nothing.
  Full-frame lossless PNG is the keyframe (session start, resolution /
  colour / capture-loss damage, or large-damage threshold).
- **Fallback / full-rate mode: same region codec with fast compression**
  (`png` `Fastest` / fdeflate). Measured to pass every Phase 2
  threshold that is measurable without transport/present. Balanced PNG
  is 5× smaller but only meets the combined ≤16.7 ms bar once rect
  encoding is parallelised (host has 12 cores; ~14 rects/frame) — to be
  validated in Phase 3/4; default policy starts with fast mode for
  motion deltas and balanced for keyframes/static.
- **No video codec in v1 — static-first slice chosen** (the TODO Phase 5
  decision, taken now as required "before Phase 2 ends"). Every lossless
  4:4:4 video codec is either rejected by the phone's MediaCodec
  (H.264 High 4:4:4 Predictive, HEVC Rext), too slow to encode on this
  host (AV1 4:4:4 CPU ~50 ms/frame; RTX 3070 Ti has no AV1 NVENC), or
  has no Android decoder (FFV1). AV1's software decoder "accepts" the
  4:4:4 stream but emits garbled YUV420 (details below). 4:2:0, even
  "lossless" 4:2:0, fails the text-legibility bar and is disallowed for
  text.
- **4:2:0 verdict: rejected** — measured legibility failure
  (`shaped_mean_err` 18.2/255, max 122 on scroll/terminal/static; 100 %
  of pixels differ), exactly as pre-registered.

## Environment

- Host: Windows 11, RTX 3070 Ti (Ampere, NVENC H.264/HEVC; no AV1
  encoder — `av1_nvenc`: `No capable devices found`), 12 threads,
  ffmpeg 9.0.2 (Gyan full build).
- Virtual display: `\\.\DISPLAY5`, 2400×1080 @ 60 Hz at x=1920, VDD
  26.12.3. Captures via DXGI Output Duplication; identical recorded PNG
  sequences fed to every codec as `rawvideo rgb24` on stdin.
- Device: Redmi Note 12 Turbo (`marble`, 23049RAD8C), Android 15,
  MediaCodec via `app_process` (shell uid), `dumpsys media.player`
  census in `docs/phase0-census.md`.
- Workloads (all 2400×1080): `scroll` (60 frames), `terminal` (60),
  `fullscreen` (60, uniform colour changes), `static-editor` (5 frames
  spread over the idle VDD publish rate; the only changing pixels are a
  blinking text caret: 1×28 px column at x=1, y=1036–1063).

## Host matrix (scroll — worst motion-for-text workload)

Steady-state ms subtract a 1-frame init run (ffmpeg spawn + codec init).
CPU % is ffmpeg process CPU (100 % = one core) from `-benchmark`.
Host decode is ffmpeg decode to `rgb24` through a pipe (upper bound).

| Codec | B/frame | Enc ms | Host dec ms | Enc CPU | Pixel-exact | Notes |
|---|---:|---:|---:|---:|---|---|
| H.264 High 4:4:4 Predictive lossless, NVENC (`gbrp`) | 312,122 | 3.7 | 11.8 | 173 % | yes | GPU enc util ~77 % avg (100 % max) |
| HEVC Rext 4:4:4 lossless, NVENC (`gbrp`) | 214,448 | 3.0 | 10.9 | 302 % | yes | GPU enc util ~84 % avg |
| H.264 High 4:4:4 lossless, x264rgb CPU | 170,514 | 9.1 | 13.1 | 847 % | yes | |
| HEVC Rext 4:4:4 lossless, x265 CPU | 47,927 | 20.4 | 11.8 | 545 % | yes | |
| AV1 High 4:4:4 lossless, libaom CPU (`-crf 0 -b:v 0`) | 28,324 | 50.6 | 10.5 | 522 % | yes | warn: `-lossless 1` is not real libaom lossless |
| FFV1 `bgr0`, CPU | 511,626 | 6.7 |11.6 | 936 % | yes | |
| H.264 4:2:0 lossless, NVENC | 156,180 | 3.3 | 12.9 | 294 % | **no** | shapedMean 18.23, max 122 |
| HEVC 4:2:0 lossless, NVENC | 118,541 | 2.2 | 12.4 | 460 % | **no** | shapedMean 18.23, max 122 |
| **Region PNG (balanced)** | **63,165** | **14.0** | — | — | **yes**† | 14.0 rects/f; keyframe 120,297 B |
| **Region PNG (fast)** | **334,553** | **5.0** | — | — | **yes**† | keyframe 534,453 B |

† Reconstruction from decoded rects is verified byte-exact against every
source frame.

Other workloads (bytes/frame / steady enc ms):

| Codec | terminal | fullscreen | static-editor (5 f) |
|---|---|---|---|
| H.264 4:4:4 NVENC | 113,422 / 3.0 | 17,013 / 3.0 | keyframe ~1.07 MB |
| HEVC 4:4:4 NVENC | 73,305 / 2.7 | 5,977 / 2.5 | keyframe ~0.79 MB |
| x264rgb CPU | 114,899 / 9.1 | 447 / 10.3 | keyframe ~494 KB |
| x265 CPU | 22,149 / 18.3 | 1,539 / 134.7‡ | keyframe ~591 KB |
| AV1 libaom CPU | 23,085 / 47.8 | 34,397 / 110.5 | keyframe ~943 KB |
| FFV1 CPU | 487,606 / 6.9 | 6,938 / 5.8 | keyframe ~2.45 MB |
| Region PNG balanced | 35,266 / 9.5 (8.2 rects/f) | 9,955 / 22.0 (0.98 rects/f) | 112,922 B keyframe, ~127 B per caret blink |
| Region PNG fast | 189,599 / 4.4 | 49,940 / 4.3 | 512,047 B keyframe, ~127 B per caret blink |

‡ x265's `ultrafast` preset was pathological on the uniform fullscreen
frames (7.4 MB/frame); `medium` fixed bytes but stayed slow there.

Takeaways:
- For text keyframes (static-editor first frame), PNG is 4–10× smaller
  than lossless intra video frames (113 KB vs 494 KB–2.45 MB).
- On scroll, region PNG balanced is 5× smaller than the best NVENC
  stream (63 KB vs 312 KB) and still exact; fast mode trades bytes for
  speed (335 KB).
- 4:2:0 error is concentrated on coloured/shaped text (max channel
  error 122–155) — illegible even though background error is small.

## Real-device MediaCodec test (60-frame scroll streams, full decode)

`CodecProbe` (MediaExtractor → configure → decode every sample) on the
Redmi Note 12 Turbo; raw output in
`docs/phase2-evidence/device-probe.txt`.

| Stream | Host profile | `findDecoderForFormat` | Decoder used | Result |
|---|---|---|---|---|
| H.264 High 4:2:0 (control) | High (8) | `c2.qti.avc.decoder` | QTI HW | **OK**, 61 f, 6.3 ms/f |
| HEVC Main 4:2:0 lossless (control) | Main (1) | `c2.qti.hevc.decoder` | QTI HW | **OK**, 61 f, 6.0 ms/f |
| H.264 4:2:0 lossless NVENC | High 4:4:4 Predictive (64!) | null | `c2.qti.avc.decoder` | **FAIL** at decode (`IllegalStateException`) |
| H.264 4:4:4 NVENC | High 4:4:4 Predictive (64) | null | `c2.qti.avc.decoder` | **FAIL** same |
| H.264 4:4:4 x264rgb | High 4:4:4 Predictive (64) | null | `c2.qti.avc.decoder` | **FAIL** same |
| HEVC 4:4:4 NVENC | Rext | null | `c2.qti.hevc.decoder` | **FAIL** same |
| HEVC 4:4:4 x265 | Rext | `c2.qti.hevc.decoder`* | `c2.qti.hevc.decoder` | **FAIL** same |
| AV1 High 4:4:4 libaom | High 4:4:4 | null | `c2.android.av1-dav1d.decoder` | "OK" 61 f, 6.6 ms/f — but **wrong output**, see below |
| AV1 Main 4:2:0 (control, 10 f) | Main | null | `c2.android.av1-dav1d.decoder` | **OK**, 11 f, 8.7 ms/f |
| FFV1 (MKV) | — | — | — | **FAIL** `no video track` (MKV with H.264 parses fine, so FFV1 is unsupported) |
| H.264 High MKV control | High (8) | `c2.qti.avc.decoder` | QTI HW | **OK**, 61 f, 5.8 ms/f |

\* `findDecoderForFormat` returned the HEVC decoder for the x265 stream
(profile unknown to the extractor) yet decoding still failed.

**AV1 4:4:4 detail:** output format was `color-format=19`
(YUV420Planar), buffers 3,888,000 B = 2400×1080×1.5 (I420) — the
decoder only advertises Main8/Main10 and YUV420 output formats and
size limit 2048×2048, yet decoded a 2400×1080 stream. Dumped frame 0
and compared to source: the GBR planes are crammed into an I420 layout,
so colours are wrong (near-black background renders green; mean abs
error 32–49/255, max 255 across RGB matrix/range conversions). Not
pixel-exact, not usable.

**Conclusion:** no 4:4:4 lossless video codec is decodable by this
phone's MediaCodec. Even H.264 lossless 4:2:0 is rejected because
NVENC tags it profile 64. HEVC 4:2:0 lossless decodes fine (Main) but
fails legibility.

## Device-side PNG decode cost (`PngBench`, 30 iterations)

BitmapFactory/libpng native, includes file open/read and ARGB_8888
expansion — an upper bound for in-app Rust PNG decode:

| Payload | Bytes | Decode ms |
|---|---:|---:|
| Scroll full frame PNG 2400×1080 | 118 KB | 26.3 |
| Scroll frame-1 delta rects, balanced (19 rects) | 100 KB | 8.8 |
| Scroll frame-1 delta rects, fast (19 rects) | 523 KB | 10.4 |
| Terminal full frame PNG | 85 KB | 24.2 |
| Terminal frame-1 delta rects, balanced (2 rects) | 5 KB | 0.34 |

## Judgement against pre-registered thresholds

Thresholds from `docs/phase0-census.md` / D4 bars, judged together
(no partial credit). #2 glass-to-glass ≤50 ms needs transport + present
and is measured at D4 (Phase 5); every other bar is measured here.

| Candidate | 1. Pixel-exact text | 2. ≤50 ms glass | 3. Scroll ≥60 fps | 4. Enc+Dec ≤16.7 ms | 5. ≤0.4 MB/f | 6. Idle ≈0 | Device decode |
|---|---|---|---|---|---|---|---|
| H.264 4:4:4 NVENC | ✓ | — | ✓ | ✓ 3.7+11.8 | ✓ 0.312 | ✓ | **✗** |
| HEVC 4:4:4 NVENC | ✓ | — | ✓ | ✓ 3.0+10.9 | ✓ 0.214 | ✓ | **✗** |
| x264rgb CPU | ✓ | — | ✓ | ✗ 9.1+13.1 | ✓ 0.171 | ✓ | **✗** |
| x265 CPU | ✓ | — | ✗ | ✗ 20.4+11.8 | ✓ 0.048 | ✓ | **✗** |
| AV1 4:4:4 CPU | ✓ | — | ✗ | ✗ 50.6+10.5 | ✓ 0.028 | ✓ | **✗** (garbled 420) |
| FFV1 | ✓ | — | ✓ | ✗ 6.7+11.6 | **✗** 0.512 | ✓ | **✗** (none) |
| H.264/HEVC 4:2:0 "lossless" | **✗** | — | ✓ | ✓ | ✓ | ✓ | H.264 ✗ / HEVC ✓ |
| Region PNG balanced (single-thread) | ✓ | — | ✓* | ✗ 14.0+8.8=22.8 | ✓ 0.063 | ✓ | ✓ |
| **Region PNG fast** | ✓ | — | **✓** (10.4 ms device; ~95 fps pipelined) | **✓ 5.0+10.4=15.4** | **✓ 0.335** (82 % of budget) | **✓** | ✓ |

\* Pipeline throughput is gated by the slower stage (host encode), so
balanced's 14 ms host encode still exceeds 60 fps in throughput
(~71 fps), but fails the pre-registered *combined* ≤16.7 ms bar at
measured single-thread speed. Parallelising rect encoding across the
host's 12 cores should cut host encode to ~3–5 ms while keeping
63 KB/frame (20 % of budget); that is an implementation task for
Phase 3/4, not a codec change. Fast mode passes everything now,
though its 0.335 MB/frame is close to the 0.4 MB/frame budget on busy
scroll (terminal is 0.19 MB/f, static ≈ 0).

- **Idle (#6):** truly static frames send 0 bytes. The static-editor
  recording's only changes were the blinking caret (28 px → one 32×56
  tile, ~127 B per blink, ~2 blinks/s → ~2.5 KB/10 s, under the
  10 KiB/10 s bar) — a realistic worst case for a focused editor. VDD
  idle duplicate publishes (~0.4 fps) are absorbed by host-side diff.
- **#2** is the only unmeasured bar; both compute stages together are
  ~15 ms, leaving ~35 ms for USB loopback transport + present, to be
  verified in D4. USB loopback in Phase 0 measured far above the
  0.4 MB/frame × 60 fps ≈ 24 MB/s need at USB 3.x speeds; fast-mode
  scroll's 0.335 MB/f is within that same 24 MB/s budget with little
  headroom, which is another reason to land parallel balanced encoding.

## Encoding policy (keyframe vs dirty-rect)

1. **Reference:** host keeps the last frame **sent** (not merely
   captured). Each new capture is compared against it pixel-by-pixel.
2. **No change:** send nothing (no packet; keepalive only at transport
   layer). This is what makes idle bandwidth exactly zero.
3. **Dirty-rect update:** changed pixels → 32×32 tile mask → merged
   axis-aligned rects → PNG per rect (fast compression for motion;
   balanced allowed for sparse/static updates). Each update carries
   `seq`, `base_seq` (the frame it applies to), rect list and payloads.
   Client applies updates to its retained frame; a `base_seq` mismatch
   → client requests keyframe.
4. **Keyframe (full-frame lossless PNG):** on session start, any
   resolution/colour-space/format change, after `DXGI_ERROR_ACCESS_LOST`
   / duplication recreation, on client resync request, and whenever
   damage is "large" (initial policy: changed tiles > 60 % of screen, or
   total changed area exceeding one full frame — tune in Phase 3; note
   full-frame fast PNG of scroll is 537 KB > 0.4 MB budget, so busy
   scroll must stay on rects).
5. **Backpressure:** under congestion, skip captures and diff against
   the last *sent* frame; drop stale frames, never queue. If the
   reference chain can't be maintained, send keyframe.
6. **No 4:2:0 path for text.** If full-motion photographic/video
   content later proves impossible within budget, the fallback is
   reduced frame rate with lossless rects, not chroma subsampling.

## Reproduce

```sh
cargo build --release -p rustymirror-host --bin encode_bench
target/release/encode_bench.exe --cmd record --workload scroll --frames 60 --out target/p2/frames/scroll --output 1
target/release/encode_bench.exe --cmd bench --dir target/p2/frames/scroll --workload scroll --csv target/p2/results.csv --dump-rects target/p2/rects/scroll
```

Device probe (JDK + Android SDK build-tools):

```sh
javac --release 8 -cp %LOCALAPPDATA%/Android/Sdk/platforms/android-35/android.jar \
  -d classes scripts/phase2-device-probe/CodecProbe.java
d8 --lib %LOCALAPPDATA%/Android/Sdk/platforms/android-35/android.jar \
  --output dex classes/*.class
adb push dex/classes.dex /data/local/tmp/codecprobe.dex
adb shell 'CLASSPATH=/data/local/tmp/codecprobe.dex app_process /system/bin CodecProbe /data/local/tmp/p2/stream.mp4'
```

## Caveats

- Workload content is synthetic WinForms/GDI-rendered but real
  Consolas/terminal text at 2400×1080 captured from the VDD; COLOURED
  text and real DXGI frames were used, not generated images.
- Host decode ms includes raw `rgb24` pipe output (~7.8 MB/frame); the
  device actually decodes to YUV420 (1.5 bytes/px). Host numbers are
  upper bounds.
- PngBench includes file I/O and ARGB expansion; the production client
  decodes from memory into RGB.
- `-lossless 1` is not a valid libaom-av1 option in ffmpeg 9.0.2 and
  silently produced lossy output; true lossless is `-crf 0 -b:v 0`
  (used in the final matrix).
- Glass-to-glass latency (#2) and sustained end-to-end fps remain D4 /
  Phase 5 measurements.
