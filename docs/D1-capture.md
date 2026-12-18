# D1 — Host capture (Phase 1)

Status: **GO (2026-12-17).** Capture half done 2026-12-15; virtual-monitor
half installed twice (2026-12-15, lost, reinstalled 2026-12-17) and
verified across reboot + S3 sleep/resume.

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

## Reinstall after silent loss (2026-12-17)

Between 2026-12-15 and 2026-12-17 the VDD install disappeared from this
PC. Observed state before reinstalling:

- No `Root\MttVDD` device (not even phantom), no `oem53.inf`, no VDD
  package in the DriverStore, no `C:\VirtualDisplayDriver`, no
  `ROOT\DISPLAY` enum key — only `\\.\DISPLAY1` 1920×1080 remained.
- `setupapi.dev.log` is continuous 2026-12-10 → 2026-12-17 (boot sessions
  through 2026-12-15 07:17) and contains **no** `MttVDD` section, i.e. no
  recorded PnP install or removal. The removal mechanism is unexplained.
- Boot sessions since: 2026-12-15 07:17 (predates the documented
  install), sleep/resume 2026-12-15 22:03 and 2026-12-16 21:49. No reboot
  has happened since the original install, so reboot survival was never
  exercised even while the driver was present.
- The 2026-12-15 capture PNGs in `target/capture*` were also gone; those
  directories are git-ignored, so no committed evidence was lost.

Reinstalled 2026-12-17 23:44 following the upstream manual-install guide
(`wiki/Installation`: copy package → configure XML → add the root display
device from the INF) with release 26.12.3 x64 driver-only zip:

| Step | Result |
|---|---|
| Asset | `VirtualDisplayDriver-x64.Driver.Only.zip`, 189,381 B, SHA-256 `9238…C066` — **matches** the hash recorded above |
| Signatures | `MttVDD.dll`, `MttVDD.cat` Authenticode **Valid**, signer SignPath Foundation |
| Settings | `C:\VirtualDisplayDriver\vdd_settings.xml`: 1 monitor, single `2400x1080@60`, RGB, hardware cursor |
| Driver store | `pnputil /add-driver MttVDD.inf /install` → **`oem8.inf`** (note: new number; the old `oem53.inf` claim could not be re-verified) |
| Root devnode | created via the devcon `install` equivalent → `ROOT\DISPLAY\0000`, "Virtual Display Driver", Started, no reboot needed |
| Display | `\\.\DISPLAY15`, **2400×1080** at x=1920 |

This path is now reproducible: `scripts/install-vdd.ps1` (elevated) does
the download, hash/signature check, settings copy, driver-store add and
devnode bind; `-VerifyOnly` prints device + screen state. Settings live
in `scripts/vdd_settings.xml`.

### Capture re-verification (2026-12-17, same host)

Workload: borderless WinForms RichTextBox on `DISPLAY15`, one coloured
line per 16 ms, release `capture_spike`, 10 s.

| Check | Result |
|---|---|
| Frames | **862 / 10.01 s = 86.1 fps**, 0 timeouts (workload-bound; the earlier 57.1 fps run was the same shape at a slower line rate) |
| Native res | dumped frames are 2400×1080, 175 KB with text content (23 KB when blank) |
| Dirty rects | 0 changed px outside reported rects across 688 diffed frames |
| Rect precision | 10.2 % (105.6 M changed / 1.03 G in rects) — over-reports, as before |
| Idle (no workload) | 3 frames / 10 s, 0 changed px — consistent with "idle ≠ zero at the DXGI layer" |

### Notes for the devnode call

`pnputil` on this host has **no `/add-device`**, so the legacy-add step
is done with SetupAPI. Two details cost a failed attempt each and are
worth keeping in `scripts/install-vdd.ps1`: the device *name* passed to
`SetupDiCreateDeviceInfo` must be the INF's **class name** ("Display"),
not the hardware ID (`0xE0000205 ERROR_INVALID_DEVINST_NAME`), and the
hardware-ID property must be **double-NUL-terminated** (devcon's
`cmds.cpp cmdInstall`).

## Reboot survival (2026-12-17 23:49)

Rebooted the host (scheduled `shutdown /r /t 60`; uptime after boot 2:45
at check time). Result:

| Check | Result |
|---|---|
| Device after boot | `ROOT\DISPLAY\0000` "Virtual Display Driver", **Started**, `oem8.inf` |
| Display | re-enumerated as `\\.\DISPLAY5`, **2400×1080** at x=1920 (name/number changed, mode intact) |
| Capture (scrolling RichTextBox, 10 s) | **870 frames / 10.10 s = 86.1 fps**, 20 timeouts, 843 frames with change |
| Dirty rects | 0 changed px outside reported rects; precision 7.0 % (103.3 M changed / 1.48 G in rects) |
| First run immediately after boot | failed mid-run with `HRESULT 0x887A0026 DXGI_ERROR_ACCESS_LOST` ("The keyed mutex was abandoned") after ~120 frames; a clean re-run 30 s later succeeded as above |

`DXGI_ERROR_ACCESS_LOST` is a transient post-boot topology/window event,
but `capture_spike` treats any DXGI error as fatal. **Phase 3+ capture
loop must handle ACCESS_LOST by recreating the duplication** (and not
treat it as a crash); the spike's error path is acceptable for a spike.

## Sleep/resume survival (2026-12-17 23:53)

Triggered S3 sleep via `rundll32 powrprof.dll,SetSuspendState 0,1,0`
(AC auto-sleep is 0; sleep is user-triggered). Event log confirms a real
cycle: Kernel-Power 42 "entering sleep, reason Application API" at
23:53:22 → Power-Troubleshooter 1, sleep 23:53:21 → wake 23:54:11
(~50 s in S3).

| Check | Result |
|---|---|
| Device after resume | `ROOT\DISPLAY\0000` Started, `oem8.inf` |
| Display | `\\.\DISPLAY5`, 2400×1080 at x=1920 |
| Capture (scrolling RichTextBox, 10 s) | **1067 frames / 10.00 s = 106.7 fps**, 0 timeouts |
| Dirty rects | 0 changed px outside reported rects; precision 7.5 % (156.8 M changed / 2.09 G in rects) |
| Frames | 2400×1080, ~179 KB with text content |

## Verdict

**GO.** Signed MIT user-mode VDD 26.12.3, installed per the upstream
manual guide and reproducible via `scripts/install-vdd.ps1`:

- loads and exposes a 2400×1080@60 display → captures cleanly at native
  resolution (0 changed px outside reported rects) at 86–107 fps on a
  scrolling-text workload (workload-bound, not capture-bound);
- survives reboot (device Started, display re-enumerated at 2400×1080,
  86.1 fps / 0 missed px) and S3 sleep/resume (106.7 fps / 0 missed px);
- idle at the DXGI layer is ~0 frames only with a static screen; the
  driver/OS can present identical frames while idle (~9 fps on 12-15; 0
  changed px) → "static ⇒ ~no packets" is a host-side diff/hash policy
  (Phase 2), not a capture-API guarantee; dirty rects over-report (7–10 %
  precision), so Phase 2 must diff pixels inside rects, not trust rect
  area.

Caveats / open reliability risks, none blocking the D1 kill criterion:

- The 2026-12-15 install **silently vanished** by 12-17 with no
  `setupapi.dev.log` record; cause unknown. Watch during daily use; a
  reinstall is one elevated `scripts/install-vdd.ps1` away.
- `DXGI_ERROR_ACCESS_LOST` was seen once immediately after boot;
  production capture must recreate the duplication instead of exiting.
- Not tested: unplug/replug of the adapter, GPU-driver update, hardware
  cursor path, HDR, multiple virtual monitors, non-2400×1080 modes.
- Single host (Windows 11 Pro 26300, RTX 3070 Ti).
