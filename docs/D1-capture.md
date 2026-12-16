# D1 — Host capture (Phase 1)

Status: **capture half done (2026-12-15); virtual-monitor half (D1 gate)
provisional GO — reliability check scripted (2026-12-16), reboot/sleep
reload runs still pending.** The kill criterion (signed IDD loads reliably
and captures cleanly at phone-native res) is proven for "captures
cleanly", still open for "loads reliably".

## Capture spike: DXGI Output Duplication

Tool: `crates/host/src/bin/capture_spike.rs`
(`cargo build --release -p rustymirror-host --bin capture_spike`, then
`target\release\capture_spike.exe --output N --seconds S --out DIR`).
Per acquired frame it copies the desktop texture to a CPU staging
texture, diffs it pixel-exact against the previous frame, and compares
changed pixels with the union of reported dirty rects + move-rect
destinations. Frames with no new desktop image (cursor-only) are skipped.

Host: Windows 11 Pro 10.0.26300, two outputs — `DISPLAY1` 1920×1080,
`DISPLAY2` 1024×768 (reports a 2048×1536 duplication mode).

Workload: a PowerShell window printing one coloured log line every
~16 ms (5 colours, scrolling) on `DISPLAY1`, over a normal browser
desktop. **Release build** — the debug build capped at 6–11 fps because
the per-pixel diff dominates, so debug numbers are discarded.

| Output | Frames | Duration | FPS | Changed px | Changed px outside reported rects | Reported-rect px |
|---|---|---|---|---|---|---|
| DISPLAY1 (scrolling log) | 590 | 10.01 s | **58.9** | 23,587,848 | **0** (0 frames) | 253,062,440 (1,559 rects) |
| DISPLAY2 (idle) | 4 | 10.03 s | 0.4 | 105,236 | 0 | 3,277,619 (3 rects) |

### Findings

- **Capture works and is fast enough**: 58.9 fps on the scrolling
  workload, which matches the workload's ~60 lines/s update rate, i.e.
  capture is not the bottleneck at 1080p. Idle output delivers ~0
  frames (4 in 10 s) — static screen ⇒ ~no frames, as the quality
  rule needs.
- **Dirty rects never under-report**: 0 changed pixels fell outside the
  reported rects across 586 diffed frames. Safe to use as the damage
  source.
- **Dirty rects heavily over-report**: only ~9.3 % of reported-rect
  pixels actually changed (23.6 M of 253 M). That is rect-granularity
  slack, not missed damage; DXGI rects are conservative. Phase 2's
  region codec should either diff pixels inside rects or accept the
  slack — it must not trust rect area as a measure of change.
- Windows Graphics Capture fallback was **not tried**: DXGI worked on
  the first attempt, so there was no need. Untested, not ruled out.

### Limits of this measurement

- Single 10 s run per output, one workload, 1080p — not the phone-native
  2400×1080 (no such display exists on this host until the virtual
  monitor lands). FPS at 2400×1080 is unmeasured.
- Rect precision counts changed pixels vs total rect pixels, and move
  rects are counted by destination only (source of a move is not marked).
- "Changed" is exact BGRA inequality with the previous *acquired* frame;
  frames dropped between acquisitions are folded into the next diff.
- Sample PNGs (`target/capture*/`) show the owner's real desktop and are
  git-ignored; do not commit them.

## D1 virtual monitor — installed; provisional GO, reliability untested

Route chosen by owner (2026-12-15): evaluate an open-source IDD before
writing our own. Candidate: **VirtualDrivers/Virtual-Display-Driver
("VDD")**, driver sources under `Virtual Display Driver (HDR)/MttVDD`.

| Item | Finding (GitHub API/README, 2026-12-15) |
|---|---|
| License | MIT (`LICENSE` in repo) |
| Activity | last push 2026-12-03, releases 26.12.3 / 26.12.2, not archived; ~10.9k stars, 214 open issues |
| Type | UMDF IddCx 1.11 user-mode driver (not a kernel driver) |
| Signing | Release packages are **signed** (free SignPath Foundation certificate, per README) — if verified on the downloaded files, **no test-signing / `bcdedit` / reboot is needed**, which beats the plan's test-signed assumption |
| Config | `C:\VirtualDisplayDriver\vdd_settings.xml`: monitor count, custom `<resolution>` width/height/refresh (decimal Hz accepted), colour format, hardware cursor |
| Our target mode | `2400x1080 @ 60` as a custom resolution (landscape phone-native, 60 Hz — see `docs/phase0-census.md`) |
| Install | `VirtualDisplayDriver-x64.Driver.Only.zip` (189 KB, manual Device Manager "add legacy hardware") or the 111 MB Virtual Driver Control app. Prefer driver-only: smaller trust surface |
| Uninstall | Device Manager → Display adapters; Safe Mode removal documented if the physical monitor goes black |

Trust risk: third-party driver binary running as a UMDF host process;
mitigated by MIT source we can read and a signed release. Before
installing, verify the Authenticode signature and subject on the
downloaded zip contents (`Get-AuthenticodeSignature`) and record the
SHA-256 here. A GPU/chipset driver update can conflict (README says
uninstall VDD first).

Self-reported caveat: the comparison table in VDD's README is the
project's own claim, not an independent evaluation.

Verified 2026-12-15: release 26.12.3 `VirtualDisplayDriver-x64.Driver.Only.zip`,
SHA-256 `9238068C6288E05445381E7BFB111D71E1A554D44F5F9293D5156D181C83C066`;
`MttVDD.dll` and `MttVDD.cat` Authenticode **Valid**, signer
`CN=SignPath Foundation, O=SignPath Foundation, L=Lewes, S=Delaware, C=US`
(INF/XML carry no signature of their own; the catalog covers the INF).
Signature validity ≠ code audit: we have not read the driver source.

## Install + capture result (2026-12-15)

Installed VDD 26.12.3 (signed, no test-signing, no `bcdedit`). Steps,
run elevated via a SetupAPI script (this `pnputil` has no `/add-device`):
`C:\VirtualDisplayDriver\vdd_settings.xml` set to one monitor with a single
`2400x1080 @ 60` mode; `pnputil /add-driver MttVDD.inf /install` →
`oem53.inf`; root device `Root\MttVDD` created and bound
(`ROOT\DISPLAY\0001`, status Started). `UpdateDriverForPlugAndPlayDevices`
reported "reboot required: True", but the display appeared immediately
without one.

| Check | Result |
|---|---|
| Appears as a Windows display | `\\.\DISPLAY16`, **2400×1080**, placed at x=1920 (`Screen.AllScreens`) |
| Capture at native res, no host rescale | DXGI duplication reports 2400×1080; dumped PNG is 2400×1080, sharp 1:1 text |
| FPS, scrolling coloured log (WinForms RichTextBox, 16 ms timer, release build) | **57.1 fps**, 572 frames / 10.01 s (workload-bound, ~60 Hz) |
| Dirty-rect accuracy | 0 changed px outside reported rects; precision 1.8 % (23.8 M changed / 1.34 G in rects) — rects over-report even more than on the physical display |
| Idle virtual display | **9.4 fps with 0 changed pixels** (95 frames / 10 s, 33 timeouts) — the driver/OS keeps presenting identical frames while idle |

Implications:
- **Idle ≠ zero at the DXGI layer.** Static-screen ⇒ ~no packets must be
  enforced by the host (hash/diff before encode), not assumed from the
  capture API. Open for Phase 2 policy.
- Rect area cannot be used as a damage-size measure (1.8 % precise).

Pre-existing on this PC (not ours, untouched): `SudoMaker Virtual Display
Adapter` (`ROOT\DISPLAY\0000`, likely behind `DISPLAY2`) and a
`spacedesk` adapter. VDD coexists with them.

Uninstall: `pnputil /remove-device ROOT\DISPLAY\0001`, then
`pnputil /delete-driver oem53.inf /uninstall` (Safe Mode if the physical
monitor goes black).

## Reliability check — D1 "loads reliably" (open)

Tool: `scripts/d1-verify.ps1` — one command that asserts the gate:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/d1-verify.ps1
# also restart the adapter to emulate unplug/replug (needs an elevated shell):
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/d1-verify.ps1 -CycleDevice
```

Checks: VDD device present and `Status OK`; a display of exactly 2400×1080
exists; DXGI exposes it; then a 10 s capture of the standard workload
(scrolling coloured log, 16 ms tick, shown by the script on the virtual
display) meets ≥50 fps, >0 changed px, and 0 changed px outside the
reported rects. Exit code 0 = PASS; log + PNGs in `target/d1-verify/`.
The spike gained `--list` (enumerate DXGI outputs and exit) so the script
can map the display to an output index instead of hardcoding `#2`.

| Run | When | Result |
|---|---|---|
| Baseline, no reboot since install | 2026-12-16, 18-day uptime | **PASS** — 2400×1080, 55.0 fps, 0 missed px |
| After reboot | pending | — |
| After sleep/resume | pending | — |
| After adapter restart (`-CycleDevice`) | pending (needs elevation) | — |

The 2026-12-15 install reported "reboot required: True", but the host has
not rebooted since (last boot 2026-11-28) — so the baseline above is the
same kernel session that loaded the driver. It shows the display has stayed
healthy for a day of normal use, not that it survives a reload. No
sleep/resume events appear in the System log window at all (this desktop
may have sleep disabled), so that case has to be provoked explicitly.

## Verdict (provisional)

**GO, provisionally.** A signed, MIT, user-mode IDD loads, exposes a
2400×1080@60 display, and DXGI captures it cleanly at native resolution
at ~57 fps on a scrolling-text workload. This meets "captures cleanly at
phone-native res" for the kill criterion. **Not yet shown:** "loads
reliably" — one install, one 10 s capture, no reboot, no sleep/resume,
no unplug/replug of the adapter, no GPU-driver-update test. The D1 box in
`TODO.md` stays open until a reboot + sleep/resume survival check passes
(`scripts/d1-verify.ps1` is the check; baseline run passes).
Single sample on one host; hardware cursor/HDR paths untested.
