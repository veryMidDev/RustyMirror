# TODO — RustyMirror

Phases are sequential; **D# = decision gate**: dependent work starts only
after a spike result is written to `docs/D#-<topic>.md` with measurements.
Checkboxes are the definition of done — update them as work lands.

**Scope (grill verdict, 2026-12-14):** personal coding tool for one
docked phone — Redmi Note 12 Turbo, cable-attached at the desk,
display-only (host keyboard/mouse drive; no input forwarding in MVP).
Core job is a *virtual* second display at phone-native resolution;
mirror-only is a failed outcome. Test-signed IDD on the owner's own PC
is acceptable indefinitely; commercial signing/distribution hardening
(D5, LAN, installers) is deferred until a distribution decision.
No calendar timebox: every spike ends in a written go/kill verdict, and
no fourth spike starts before a daily-usable slice exists.

## Phase 0 — Foundations

- [x] Cargo workspace scaffold (`crates/protocol`, `host`, `android`,
      `platform`) per `AGENTS.md` layout; workspace lints + dev profile
- [x] Rune pinned by git `rev` (same rev everywhere, all 5 patches),
      zero `Patch ... was not used` warnings on `cargo check`
      (rev `9cb186d3d0744695eef1c5d03d308a0878cbb1f7`; verify bumps with
      `scripts/check_rune_pins.py --rune-manifest scripts/rune-Cargo.toml`)
- [x] Placeholder Rune windows build/run headless (`--snap`, `--tree`)
      on host; `cargo test` green with one Runtime test
- [x] CI (or documented local gate): `fmt --check`, `clippy -D warnings`, `test`
      (`.github/workflows/ci.yml`, windows-latest)
- [x] `codegraph init` done; `.codegraph/` git-ignored in `.gitignore`
- [x] **Phase 0 Rune-Android spike (D3 pulled forward):** Rune APK
      installs/launches on the Redmi Note 12 Turbo and presents a wgpu
      texture; packaging method + verdict in `docs/D3-android.md`.
      **Kill criterion:** failure here drops Rune-Android (fallback:
      native Android shell for present, Rune retained for host UI only)
      before any capture/codec spend.
      *(2026-12-14: **GO** — installs/launches/presents on marble,
      toggle tap flips state on-device; evidence in
      `docs/d3-evidence/`. Packaging deviation: `rune android build`
      (cross-platform CLI) instead of `scripts/android-run.sh`, which
      refuses Windows hosts.)*
- [x] **Phase 0 device/codec census:** MediaCodec capability dump from
      the Redmi Note 12 Turbo (4:4:4/lossless profiles actually exposed,
      HW vs SW), host GPU + encoder path identified, docked orientation
      confirmed (sets virtual-display mode), and the measurable scrcpy
      legibility failure stated in one sentence. **Pre-register Phase 2
      kill thresholds** (max encode+decode ms, max MB per scroll frame
      at phone-native res) in `docs/` *before* benchmarking — thresholds
      invented after results do not count.
      *(2026-12-14: host + device measured via adb, thresholds
      pre-registered in `docs/phase0-census.md` — dump exposes no
      4:4:4/lossless MediaCodec profile (HW or SW); docked orientation
      assumed **landscape** by owner (2400×1080; recorded as assumption,
      not measurement). USB throughput measured 2026-12-15: ~24 MB/s
      host→phone (USB 2.0 class), budget ≈0.4 MB/frame at 60 fps.
      scrcpy comparison measured 2026-12-15: 99.99 % of pixels differ,
      coloured-glyph mean error 10.4 — see census doc.)*

## Phase 1 — Host capture spike

- [x] Capture a known screen (terminal with coloured text + a scrolling
      log) via DXGI Output Duplication, fall back Windows.Graphics.Capture
      *(2026-12-15: DXGI worked, WGC fallback not needed/untried;
      `crates/host/src/bin/capture_spike.rs`)*
- [x] Dump frames to PNG; report capture FPS + dirty-rect accuracy
      (changed pixels vs reported rects) in `docs/D1-capture.md`
      *(58.9 fps at 1080p; 0 missed px; rects ~9 % precise)*
- [x] **D1 — virtual monitor path (core, not optional):** virtual
      display *is* the product; mirror-only = failure, not a fallback.
      Personal-scope decision: test-signed IDD on the owner's PC only
      (own UMDF driver or evaluated bundled open-source driver — record
      source, license, and trust risk). Commercial EV signing/WHQL is
      off the critical path unless/until distribution is decided.
      **Kill criterion:** no test-signed IDD that loads reliably and
      captures cleanly at phone-native res → RustyMirror stops here.
      *(2026-12-15: provisional GO — signed VDD 26.12.3 (no test-signing
      needed) captures cleanly at 2400×1080. 2026-12-17: the 12-15
      install had silently vanished (no PnP record in
      `setupapi.dev.log`); reinstalled per the upstream manual guide —
      `ROOT\DISPLAY\0000`/`oem8.inf`, reproducible via
      `scripts/install-vdd.ps1`. Reboot 23:49: Started, `\\.\DISPLAY5`
      2400×1080, 86.1 fps / 0 missed px (one transient
      `DXGI_ERROR_ACCESS_LOST` right after boot — capture loop must
      recreate duplication). S3 sleep/resume 23:53–23:54: 106.7 fps /
      0 missed px. **GO** — see `docs/D1-capture.md`; watch the silent
      loss during daily use.)*
- [x] Virtual monitor appears in Windows display settings, capture
      from it at phone-native resolution — no host rescale
      *(2026-12-15: VDD 26.12.3 → `\\.\DISPLAY16` 2400×1080, 57 fps native
      capture; see `docs/D1-capture.md`)*

## Phase 2 — Encode-for-text spike ✔ gate D2

Benchmark on identical captures at **phone-native resolution**
(static editor, coloured terminal, fast scroll, full-screen change) —
record legibility (pixel-diff vs source), MB/frame, encode ms,
CPU/GPU %, on host hardware (GPU/encoder from the Phase 0 census).
Judge against the **pre-registered kill thresholds** and the D4 bars
(pixel-exact static, ≤50 ms glass-to-glass, ≥60 fps scroll, idle ≈ 0)
simultaneously — no partial credit.
Budget against **measured USB throughput** (e.g. loopback `adb reverse`
at USB 2.0 vs 3.x cable speeds), not theoretical wire speed — lossless
is only viable under the real link budget:

- [x] H.264 High 4:4:4 Predictive (lossless) — encoder + Android
      decoder support tested on a real device, not assumed
      *(2026-12-18: host pixel-exact via NVENC `gbrp` 312 KB/f @3.7 ms
      scroll and x264rgb 171 KB/f @9.1 ms; phone's QTI decoder rejects
      profile 64 — `findDecoderForFormat=null`, decode error. Also
      rejects H.264 lossless 4:2:0, which NVENC tags profile 64.)*
- [x] HEVC lossless, AV1 (HW/SW), FFV1 — same matrix
      *(2026-12-18: HEVC Rext NVENC/x265 exact on host (214/48 KB/f)
      but phone rejects Rext; AV1 4:4:4 CPU exact on host
      (`-crf 0 -b:v 0`) but 50 ms/f encode and phone dav1d emits
      garbled YUV420; no AV1 NVENC on RTX 3070 Ti; FFV1 512 KB/f and
      no Android decoder. 4:2:0 lossless fails legibility:
      shapedMean 18.2, max 122. See `docs/D2-codec.md`.)*
- [x] Region codec fallback: dirty rects encoded losslessly
      (PNG/zstd-style) for static regions + video codec for motion
      *(2026-12-18: lossless dirty-rect PNG tested on all four
      workloads and real device decode (PngBench); no device-decodable
      lossless video codec exists for this phone, so motion uses the
      same region codec (fast compression) — no video codec in v1.)*
- [x] **D2 — pick default + fallback codec** from the matrix; 4:2:0 is
      allowed only if measurements show text stays legible (expect: no)
      *(2026-12-18: **default = lossless dirty-rect PNG**, fast mode for
      motion / balanced for keyframes+static (planned parallel rect
      encode); fallback = same region codec full-frame PNG keyframe.
      4:2:0 rejected on measured legibility. Region PNG fast scroll:
      0.335 MB/f, host enc 5.0 ms + device dec 10.4 ms = 15.4 ms,
      exact, idle ≈ 0 (caret blink 127 B ≈ 2.5 KB/10 s). D2 verdict in
      `docs/D2-codec.md`, raw data `docs/phase2-evidence/`.)*
- [x] Policy decided: when to send keyframe vs dirty-rect update,
      keyframe on damage/resolution change
      *(2026-12-18: diff against last sent frame; unchanged ⇒ 0 bytes;
      tile-merged rect PNGs otherwise; full-frame PNG keyframe on
      session start, resolution/format change, DXGI access lost,
      client resync, or >60 % tile damage (tune Phase 3). Details in
      `docs/D2-codec.md` §Encoding policy.)*

## Phase 3 — Protocol + USB transport v0

- [x] `crates/protocol`: versioned frame header (seq, timestamp,
      resolution, codec config, dirty rects), control messages;
      round-trip tests
      *(2026-12-18: wire v1 `PROTOCOL_VERSION=1`, framing
      `[u32 LE len][u8 kind][body]`, Hello/RequestKeyframe and
      HelloAck/Frame/Error; keyframe/update invariants + 10 tests pass.
      `crates/transport` adds QUIC/TLS + TCP-datagram adapter.)*
- [x] **USB primary (personal MVP):** QUIC (`quinn`) on host loopback,
      tunnelled to the docked phone via `adb reverse tcp:47000 tcp:47000`
      (host listener -> phone loopback; `adb forward` is the opposite
      direction) — acceptable indefinitely for a personal tool (owner's
      phone, USB debugging always on). TLS stays. **Pairing decision
      (2026-12-18): ADB authorization is NOT pairing — it is only the
      dev-link prerequisite. Required pair = host-printed 128-bit token
      in `Hello` (constant-time compare; wrong -> `Unauthorized`) +
      SHA-256 self-signed cert fingerprint pin copied out-of-band
      (wrong -> TLS failure). Default fresh identity/token per `serve`
      run; `--identity-file` opts into stable cert across restarts.
      PIN/QR UI wrapper deferred to Phase 5 Rune UI, same crypto.
      Never unauthenticated; loopback-only opt-in listener, one client
      at a time. Details `docs/phase3-usb-transport.md`.)*
- [x] LAN fallback (QUIC + mDNS): **deferred post-MVP** — cable is the
      desk's natural state; revisit only if daily use proves otherwise.
      *(deferred; no LAN work in v1)*
- [x] Backpressure: server drops stale frames, client renders newest;
      cable unplug/replug handled as a clean reconnect
      *(2026-12-18 real USB: 40 ms slow decoder -> host
      `superseded=226 identical_skipped=8` for 155 frames, no queue;
      final hash matched. Host kill + reverse remove/restore ->
      `CONNECT_FAIL` x19, 2 sessions, attempt 21 fresh keyframe, hash
      matched. Reconnect path exercised without physical unplug; the
      Phase 5 soak still pulls the cable. Details
      `docs/phase3-usb-transport.md`.)*
- [x] **D5 — production USB path: deferred** until/unless a
      distribution decision is made. Then spike (a) USB tethering
      RNDIS/NCM vs (b) Android Open Accessory on a real device; record
      choice in `docs/D5-usb-transport.md`. No D5 work in v1.
      *(deferred, none in v1)*
- [x] Acceptance: end-to-end over USB (harness decoder) shows test
      terminal with static-screen bandwidth ≈ 0, no queued frames,
      and measured USB throughput recorded for the Phase 2 budget
      *(2026-12-18 `rm-harness` on Redmi Note 12 Turbo over
      `UsbFfs`/`adb reverse`: 36 s mixed run 715 frames / 184.6 MB app
      / 7.9 ms avg encode / 0 errors, hash match; static intervals
      0 frames/0 bytes/0 tunnel deltas (caret blink 184-379 B/s dirty
      rects); scroll 49-54 fps, 18.4-22.7 MB/s app, peak tunnel
      23.2 MB/s per 979 ms vs measured ~24 MB/s USB 2.0 budget — little
      headroom, Phase 4 must optimize encode policy before D4 fps
      sign-off. Logs `docs/phase3-evidence/`.)*

## Phase 4 — Android client (Rune) spike ✔ gate D3

- [ ] **D3 — present path (remainder; Phase 0 spike already proved
      Rune-Android launches/presents):** MediaCodec HW decode → wgpu
      texture (AHardwareBuffer/Surface interop) vs software decode →
      upload. Spike both thinly on the Redmi Note 12 Turbo; measure
      feasibility at phone-native res with the ≥60 fps scroll floor,
      then decide.
- [ ] Rune app packaged for Android (NDK) per the Phase 0 spike;
      packaging method recorded in `docs/D3-android.md`
- [ ] Connects to the host over the USB dev link (`adb reverse
      tcp:47000 tcp:47000` on the PC → loopback endpoint from Phase 3);
      no Wi-Fi needed for the spike
- [ ] View: 1:1 + integer-scale fit, pan, pinch-zoom, letterbox
      (never filter-scaled by default)
- [ ] Decoded-frame stats overlay behind a debug flag (fps, codec, dropped)

## Phase 5 — End-to-end USB MVP ✔ gate D4

- [ ] Host serves the **virtual** display → Android shows legible
      terminal (§README quality rules) over USB. One client, cable only,
      display-only (no input forwarding). LAN fallback deferred (see
      Phase 3); it lands only with a distribution decision.
- [x] **Decide before Phase 2 ends:** static-first slice (dirty-region
      lossless only, daily-usable for static terminal text; motion
      codec sized by a daily-use trial) vs video-codec-in-v1.
      Recommendation: static-first — proves IDD + capture + transport +
      present + legibility with zero codec risk.
      *(2026-12-18, at D2: **static-first slice chosen** — dirty-region
      lossless PNG only; no lossless video codec is decodable by the
      target phone (see `docs/D2-codec.md`).)*
- [ ] **D4 — acceptance numbers**, measured on real hardware and
      recorded in `docs/D4-mvp-results.md`:
  - [ ] Static coloured text: pixel-exact (or ≤ agreed epsilon) vs source
  - [ ] Glass-to-glass latency over USB ≤ ~50 ms target (scrolling terminal)
  - [ ] Scroll ≥ 60 fps at phone-native res (miss = codec premise revisits)
  - [ ] Idle bandwidth ≈ 0; dropped-frame counter sane under load
  - [ ] 10 min soak: no freeze, handles host resolution change + reconnect
- [ ] Host Rune UI: display picker/resolution, pairing PIN/QR, live
      viewer indicator, start/stop — minimal, accessible labels
- [ ] Soak includes unplug/replug mid-session: client recovers or shows
      a clean "cable disconnected" state, never a frozen frame

## Phase 6 — Input forwarding (deferred; display-only MVP)

Deferred by grill verdict: the phone is a display-only mini-monitor
driven by host keyboard/mouse. Revisit only if daily use proves
phone-side touch/keyboard is needed.

- [ ] Android keyboard/touch/scroll → host (`SendInput`); IME text
      entry behaviour spiked (physical keys vs soft keyboard)
- [ ] Mapping policy: absolute pointer vs touchpad-relative; pinch
      stays client-side zoom, never forwarded as host gestures
- [ ] Optional: clipboard sync (text only), behind explicit opt-in

## Phase 7 — Hardening & packaging (only if distributing)

Everything here is gated on an explicit distribution decision;
none of it is v1 personal scope.

- [ ] Reconnect/resume, host sleep/wake, client backgrounding
- [ ] **D5 production USB transport** implemented (tethering or AOA per
      spike) — no developer mode / ADB required for end users
- [ ] LAN fallback verified end-to-end on a real device
- [ ] Security review: pairing, TLS config, binding exposure test
- [ ] Commercial driver signing (EV cert/WHQL) + host installer;
      Android signing — test-signing is personal-scope only
- [ ] Perf regression checks added to CI gate (Phase 2 matrix rerun)

## Open questions

- Rune-on-Android maturity: riskiest unknown — now a Phase 0 spike
  (D3 pulled forward). Fail = Rune-Android dropped, native shell for
  present only. Decide by measurement, on the Redmi Note 12 Turbo.
- Target Android floor: **resolved** — Redmi Note 12 Turbo only
  (personal tool); no generic API-level compatibility promise. Its
  exposed 4:4:4/lossless MediaCodec profiles come from the Phase 0 dump.
- Host GPU/encoder + the measurable scrcpy failure sentence: TBD in
  the Phase 0 census; Phase 2 thresholds pre-registered there.
- USB floor: does the actual docked cable/phone link cap lossless at
  phone-native res below the 60 fps scroll floor? (Phase 2 budget must
  state the measured link.)
- Static-first slice vs video-codec-in-v1: decide before Phase 2 ends
  (see Phase 5).
- Audio: permanently out of scope, or later phase? (Default: out.)
