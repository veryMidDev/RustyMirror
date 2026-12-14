# AGENTS.md — RustyMirror

Rust-first virtual-monitor mirroring: Windows host → Android client,
optimized for legible CLI/coding text. Read `README.md` (why) and
`TODO.md` (phases/gates) before changing direction.

**Scope (grill verdict, 2026-12-14):** a personal coding tool for one
docked phone (Redmi Note 12 Turbo, USB-attached, display-only — host
keyboard/mouse drive). The virtual display is the product (mirror-only
= failure); test-signed IDD on the owner's PC is acceptable. D5
production USB, LAN fallback, input forwarding, and commercial
signing/installers are deferred until an explicit distribution
decision. No calendar timebox: each spike ends in a written go/kill
verdict in `docs/`.

## Stack & hard rules

| Layer | Choice |
|---|---|
| Language | Rust (edition 2024), MSVC toolchain on Windows |
| UI (both ends) | Rune — `anomalyco/rune`, pinned git `rev` |
| Host capture | DXGI Output Duplication / Windows.Graphics.Capture |
| Virtual monitor | Indirect Display Driver (IDD), test-signed (personal scope) — gate D1 in `TODO.md`; commercial signing only if distributing |
| Transport | **USB primary** (QUIC/TLS over ADB-forwarded loopback; personal MVP — production D5/LAN deferred until distribution decision), PIN/QR pairing per Phase 3 decision |
| Android decode | MediaCodec (HW) if the spike allows → wgpu present; target device is the Redmi Note 12 Turbo only |

**Rune pin rule (learned from `rune-hello`):** Rune is pre-release. The
dependency and **every** `[patch.crates-io]` entry (winit, sctk-adwaita,
parley_engine, wgpu-hal, naga) must use the same repo URL and the same
`rev`. Bump = update all of them together, re-check Rune's root
`Cargo.toml` at that rev for the patch list, and confirm `cargo check`
prints zero `Patch ... was not used` warnings. Use Rune's dev-profile
settings (`debug = "line-tables-only"`, packages `debug = false`) to keep
builds tractable. Rune-on-Android is a Phase 0 go/kill spike (D3 pulled
forward): if Rune cannot install/launch/present a wgpu texture on the
Redmi Note 12 Turbo, drop Rune-Android (native shell for present, Rune
for host UI) before spending on capture/codec.

**Thin-shim rule:** non-Rust code only at unavoidable platform boundaries —
the IDD driver (C++ COM/UMDF), Android decode interop (NDK/MediaCodec,
JNI), and USB interop if gate D5 picks AOA/tethering. Shims expose a
narrow Rust-facing API; all protocol, encode policy, UI, and state logic
stays in Rust. Never put business logic in C++/Kotlin.

**USB-first rule:** the cable is the primary link — low jitter and far
more predictable bandwidth than Wi-Fi, which is what makes lossless /
4:4:4 text encoding viable. Personal scope: the phone lives docked by
cable, so ADB-forwarded loopback is the indefinite MVP link (D5/LAN
deferred until distribution). If LAN is ever added it goes behind the
same protocol, never a separate code path. Handle cable pull/replug
as a normal reconnect event, not a crash.

**Protocol rule:** `crates/protocol` is shared and platform-free (no
Windows/Android deps). Wire format changes are versioned there first,
with tests, before either end consumes them.

## Target layout (not yet scaffolded — TODO Phase 0)

```
crates/
  protocol/    wire types: frames, dirty rects, codec config, control msgs
  host/        Windows app: capture, encode, serve, Rune UI
  android/     Android app: Rune UI, USB connect (LAN fallback), decode+present (cdylib)
  platform/    thin shims only: IDD glue, MediaCodec/wgpu interop
docs/          ADRs / spike results (one file per decision gate)
```

Scaffold steps live in `TODO.md` Phase 0. Don't invent extra crates
without updating this layout and `TODO.md`.

## Quality bar — text legibility is the product

- Never scale framebuffer to the window with filtering as the default
  path; offer 1:1 and integer scaling. Letterboxing beats blur.
- Default encode path must not subsample chroma for desktop content
  (no plain 4:2:0). Any lossy mode needs a measured legibility result
  in `docs/` (TODO Phase 2) before it can ship.
- Static screen ⇒ ~no packets (dirty-region updates only). If a change
  makes idle bandwidth non-trivial, justify it in the PR/commit.
- Drop stale frames under backpressure; never build a latency queue.

## Commands (once Phase 0 lands)

```sh
cargo check            # host workspace
cargo test             # incl. headless Rune Runtime tests
cargo clippy -- -D warnings
cargo fmt --check
adb forward tcp:47000 tcp:47000   # USB dev link: phone loopback → host
```

Rune headless verification (no display needed, debug builds):

```sh
cargo run -- --snap target/shot.png --scene <name>
cargo run -- --tree target/tree.json
```

Android target: install NDK + `aarch64-linux-android` target; use the
packaging method chosen in the Phase 0 Rune-Android spike (`cargo-apk`
vs manual `cdylib` + Gradle shell) — if that spike fails, the fallback
native shell is the documented exception to "no Kotlin UI".

## Workflow

1. Work phase-by-phase in `TODO.md`; a decision gate (D1…) must close
   with a spike result in `docs/` before dependent work starts.
2. Surgical changes: match existing style, no unrelated refactors,
   delete only code your change orphaned.
3. Verify before claiming done: reproduce → fix → test. For UI, a
   `--snap` screenshot or headless Runtime test beats "looks right".
4. Update `TODO.md` checkboxes and this file when conventions change.
5. This repo is CodeGraph-indexed (`.codegraph/`): use `codegraph_explore`
   for code questions before grep/read loops; run `codegraph sync`
   after structural changes. `.codegraph/` is git-ignored and
   regenerable via `codegraph init`.

## Security non-negotiables

- USB/LAN ≠ trusted: authenticated pairing (PIN/QR), TLS for all streams,
  no unauthenticated host ever appears as connectable. (ADB's own USB
  debugging authorization is a dev-link prerequisite, not pairing.)
  Personal-MVP exception requires an explicit written decision in
  `TODO.md` Phase 3 before any relaxation — never drop pairing silently.
- Host binds opt-in only, shows live viewer state in its UI, one
  client at a time for v1.
- No credentials, tokens, or pairing secrets in the repo.
