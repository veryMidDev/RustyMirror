# D3 (pulled forward to Phase 0) — Rune-Android spike

Status: **GO (2026-12-14)** — see Verdict below. The kill criterion
was recorded before any device run, so it could not be softened
after the fact; the spike met it as written.

## Kill criterion (pre-registered)

If a Rune APK cannot install/launch on the Redmi Note 12 Turbo and
present a wgpu texture, Rune-Android is dropped (fallback: native
Android shell for present, Rune retained for host UI only) **before**
any capture/codec spend. Success requires all of: APK installs,
launches, and presents a wgpu texture on the real device.

## Blocked on this machine (2026-12-14, updated)

- adb now installed (1.0.41, `%LOCALAPPDATA%\Android\platform-tools`)
  and the phone enumerates (`marble`, 23049RAD8C). JDK 25 present.
- Still missing: Android SDK platform + build-tools, NDK, `kotlinc`,
  and the `aarch64-linux-android` Rust target.
- Unblock: install SDK platform/build-tools + NDK + `kotlinc`
  (Rune's `ANDROID.md` prerequisites), `rustup target add
  aarch64-linux-android`, then build/install via the packaging above.

## Progress 2026-12-14: toolchain complete, APK builds, install blocked by phone

Installed: cmdline-tools 12.0, `platforms;android-35`,
`build-tools;35.0.0`, `ndk;30.0.16248370` (latest stable; windows
clang verified), kotlinc-jvm 2.5.0, `aarch64-linux-android` Rust
target, `rune-cli` at the pinned rev. `ANDROID_HOME` /
`ANDROID_NDK_HOME` / `JAVA_HOME` (was stale → JDK 21) set as user env.

Packaging deviation from the plan above: Rune's
`scripts/android-run.sh` refuses Windows hosts, so the APK was built
with the cross-platform path: `rune android build --manifest-path
crates/android/Cargo.toml --abi arm64-v8a` → signed debug APK
163.6 MB at `target/android/rustymirror-android/`. (kotlinc 2.5.0 vs
build-tools 35 R8 emits non-fatal metadata warnings; APK still built
and signed.)

**Install blocked** (resolved same day): `adb install` initially →
`INSTALL_FAILED_USER_RESTRICTED: Install canceled by user` (HyperOS
V816 / OS3.0.5.0.VMRCNXM). Owner enabled Developer options → Install
via USB on the phone; retry installed cleanly (`Success`).

## Verdict: GO (2026-12-14, Redmi Note 12 Turbo `marble`)

Measured on the real device:

- APK (debug, arm64-v8a, signed): 163.6 MB — `rune android build
  --manifest-path crates/android/Cargo.toml --abi arm64-v8a`.
- `adb install -r` → Success; `am start
  dev.rustymirror.client/dev.rune.RuneActivity` → process alive
  (pid 26028), no crash in logcat.
- **Presents a wgpu texture**: screencap shows the placeholder UI
  rendered full-screen at 1080×2316 logical
  (`docs/d3-evidence/phone-initial.png`).
- **Live frame loop**: `adb shell input tap` on the toggle flipped
  state on-device — status text changed to "Connected (placeholder
  — no stream yet)", switch animated on
  (`docs/d3-evidence/phone-toggle-on.png`).

All three kill-criterion conditions (installs / launches / presents)
are met, so **Rune-Android stays**; the native-shell fallback is not
triggered. Caveats for later phases, not gate issues: debug APK is
huge (160.8 MB stripped .so; use `--release`/`--compact` when
packaging matters), and kotlinc 2.5.0 vs build-tools 35 R8 emits
non-fatal metadata warnings.

## Packaging method (chosen, to be confirmed by the spike)

Following Rune's own `examples/android-hello` at the pinned rev
(`9cb186d3d0744695eef1c5d03d308a0878cbb1f7`):

- Compile `crates/android` as a `cdylib` (`rustymirror_android`) with
  a `rune::android_main!` entry point and the `AndroidManifest.xml`
  RuneActivity/`dev.rune.lib_name` pattern already in-tree.
- Build the APK with Rune's native packaging (`rune android build`,
  or Rune's `scripts/android-run.sh` from the pinned checkout):
  aapt2/d8/zipalign via the SDK, no Gradle, no Kotlin UI of our own —
  Rune ships the Kotlin host (`dev.rune.RuneActivity`/`RuneView`)
  inside the `rune` crate, which keeps the thin-shim rule intact.
  Confirmed by the spike, with one deviation: `android-run.sh`
  refuses Windows hosts (Linux/Darwin only), so the cross-platform
  `rune android build` CLI was used — same Kotlin host, aapt2/d8/
  zipalign pipeline, no Gradle.

## Next step

D3 remainder is Phase 4 (MediaCodec HW → wgpu texture interop);
this Phase 0 spike only proved launch + present + interactive loop.
