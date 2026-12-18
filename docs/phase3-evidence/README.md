# Phase 3 USB acceptance evidence (2026-12-18)

Raw logs from `scripts/phase3-usb-accept.ps1 -Push` on the docked target
phone over the ADB USB tunnel. Summary, protocol notes and numbers:
[`../phase3-usb-transport.md`](../phase3-usb-transport.md).

Environment:

- Host: Windows 11 x64, Rust 1.99.1 MSVC; virtual display output #2
  (`\\.\DISPLAY17`) 2400x1080, `target\release\serve.exe` (`PngMode::Auto`).
- Device: Redmi Note 12 Turbo (`23049RAD8C`, Android 15, serial
  `e3e6b6e3`), release `rm-harness` built for `aarch64-linux-android`
  (NDK 27.1.12297006) and pushed to `/data/local/tmp/rm-harness`.
- Link: `adb -s e3e6b6e3 reverse tcp:47000 tcp:47000` (`UsbFfs`), phone
  loopback `127.0.0.1:47000` -> host loopback `127.0.0.1:47000`.

Files:

- `harness-usb-workloads.log`, `serve-workloads.log`,
  `serve-workloads.err` - 36 s workload run: static-editor 8 s, terminal
  8 s, scroll 7 s, fullscreen 4 s, static-editor tail.
- `harness-usb-slowclient.log`, `serve-backpressure.log`,
  `serve-backpressure.err` - 18 s scroll with `--decode-delay-ms 40`
  (slow client; host coalesces/drops stale captures).
- `harness-usb-reconnect.log`, `serve-reconnect1.log`,
  `serve-reconnect1.err`, `serve-reconnect2.log`,
  `serve-reconnect2.err` - host session killed, tunnel removed/restored,
  host restarted with the same identity/token; harness retries and
  resumes with a fresh keyframe.

Redactions and hygiene:

- Every `SERVE token=<32 hex>` line was replaced with
  `SERVE token=<redacted>` before copying here. Tokens are ephemeral
  per-run pairings and must never be committed.
- The optional `host-identity.txt` written by the reconnect script
  contains a private key; it stayed in git-ignored `target/` and the
  script deletes it when done. It is **not** part of this evidence.
- Fingerprints in the logs are public SHA-256 certificate hashes, kept so
  the reconnect fingerprint-stability check is auditable.
