<#
.SYNOPSIS
  D1 reliability check — the virtual display loads and captures cleanly.

.DESCRIPTION
  Run this after a reboot, after sleep/resume, or after an adapter restart.
  It checks the VDD device state, finds a display of the expected size,
  shows the standard scrolling coloured-log workload on it, captures for
  N seconds with the DXGI spike, and asserts the Phase 1 numbers:
  expected resolution, >= -MinFps, and zero changed pixels outside the
  reported dirty rects.

  Exit code 0 = PASS, 1 = FAIL. PNG/log samples land in target/d1-verify/
  (git-ignored — they show the real desktop).

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts/d1-verify.ps1

.EXAMPLE
  # Restart the adapter first (needs an elevated shell) to emulate unplug/replug.
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts/d1-verify.ps1 -CycleDevice
#>
[CmdletBinding()]
param(
    [int]$Seconds = 10,
    [int]$ExpectWidth = 2400,
    [int]$ExpectHeight = 1080,
    [double]$MinFps = 50,
    [string]$DeviceInstanceId = 'ROOT\DISPLAY\0001',
    [switch]$CycleDevice
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$spike = Join-Path $repo 'target\release\capture_spike.exe'
$outDir = Join-Path $repo 'target\d1-verify'
if (-not (Test-Path $spike)) {
    throw "missing $spike - build it with: cargo build --release -p rustymirror-host --bin capture_spike"
}

$results = [System.Collections.Generic.List[object]]::new()
function Add-Result([string]$Check, [bool]$Ok, [string]$Detail) {
    $results.Add([pscustomobject]@{ Check = $Check; Ok = $Ok; Detail = $Detail })
}

# 1. Device state (the "loads reliably" half of the D1 kill criterion).
if ($CycleDevice) {
    $admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).
        IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    if (-not $admin) { throw '-CycleDevice needs an elevated shell (pnputil disable/enable)' }
    Write-Host "restarting $DeviceInstanceId ..."
    pnputil /disable-device $DeviceInstanceId | Out-Null
    Start-Sleep -Seconds 3
    pnputil /enable-device $DeviceInstanceId | Out-Null
    Start-Sleep -Seconds 5
}
$dev = Get-PnpDevice -InstanceId $DeviceInstanceId -ErrorAction SilentlyContinue
Add-Result 'device present' ($null -ne $dev) $(if ($dev) { $dev.FriendlyName } else { 'not found' })
Add-Result 'device started' ($dev.Status -eq 'OK') "status $($dev.Status)"

# 2. The display itself at phone-native size, no host rescale.
Add-Type -AssemblyName System.Windows.Forms
$screen = [System.Windows.Forms.Screen]::AllScreens |
    Where-Object { $_.Bounds.Width -eq $ExpectWidth -and $_.Bounds.Height -eq $ExpectHeight } |
    Select-Object -First 1
Add-Result "display ${ExpectWidth}x${ExpectHeight}" ($null -ne $screen) $(if ($screen) {
    "$($screen.DeviceName) at $($screen.Bounds.X),$($screen.Bounds.Y)"
} else {
    "screens: $(($([System.Windows.Forms.Screen]::AllScreens).Bounds | ForEach-Object { "$($_.Width)x$($_.Height)" }) -join ', ')"
})
if ($null -eq $screen) {
    $results | Format-Table -AutoSize
    Write-Host 'FAIL - no virtual display to capture'
    exit 1
}

# 3. Map the screen to the spike's output index (DXGI numbering is not stable).
$name = $screen.DeviceName.TrimEnd([char]0)
$idx = $null
foreach ($l in & $spike --list) {
    if ($l -match '^output #(\d+): (\S+) (\d+)x(\d+)') {
        if ($matches[2] -eq $name -and [int]$matches[3] -eq $ExpectWidth -and [int]$matches[4] -eq $ExpectHeight) {
            $idx = [int]$matches[1]
        }
    }
}
Add-Result 'capture output found' ($null -ne $idx) $(if ($null -ne $idx) { "output #$idx" } else { "no DXGI output for $name" })
if ($null -eq $idx) {
    $results | Format-Table -AutoSize
    Write-Host 'FAIL - the display exists but DXGI does not expose it'
    exit 1
}

# 4. Standard workload (scrolling coloured log, 16 ms tick) + measured capture.
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
Add-Type -AssemblyName System.Drawing
$form = New-Object System.Windows.Forms.Form
$form.FormBorderStyle = 'None'
$form.StartPosition = 'Manual'
$form.Bounds = New-Object System.Drawing.Rectangle(
    $screen.Bounds.X, $screen.Bounds.Y, $screen.Bounds.Width, $screen.Bounds.Height)
$form.TopMost = $true
$rt = New-Object System.Windows.Forms.RichTextBox
$rt.Dock = 'Fill'
$rt.WordWrap = $false
$rt.BackColor = [System.Drawing.Color]::FromArgb(12, 12, 12)
$rt.Font = New-Object System.Drawing.Font('Consolas', 14)
$form.Controls.Add($rt)

$palette = @(
    [System.Drawing.Color]::FromArgb(220, 220, 220),
    [System.Drawing.Color]::FromArgb(78, 201, 176),
    [System.Drawing.Color]::FromArgb(220, 220, 170),
    [System.Drawing.Color]::FromArgb(206, 145, 120),
    [System.Drawing.Color]::FromArgb(86, 156, 214)
)
$script:line = 0
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 16
$timer.Add_Tick({
    $script:line++
    $text = 'line {0:d5}  colour probe WgMjQ 0123456789  the quick brown fox jumps' -f $script:line
    $rt.AppendText("$text`n")
    $rt.Select($rt.TextLength - $text.Length - 1, $text.Length)
    $rt.SelectionColor = $palette[$script:line % $palette.Count]
    $rt.SelectionStart = $rt.TextLength
    $rt.ScrollToCaret()
})

$log = Join-Path $outDir 'capture.log'
$form.Show()
$timer.Start()
Start-Sleep -Milliseconds 600
try {
    $proc = Start-Process -FilePath $spike -NoNewWindow -PassThru -RedirectStandardOutput $log -ArgumentList @(
        '--output', $idx, '--seconds', $Seconds, '--out', (Join-Path $outDir 'frames'))
    while (-not $proc.HasExited) {
        [System.Windows.Forms.Application]::DoEvents()
        Start-Sleep -Milliseconds 5
    }
} finally {
    $timer.Stop()
    $form.Close()
}

$text = Get-Content $log -Raw
$res = if ($text -match 'capturing output #\d+: (\d+)x(\d+)') { "$($matches[1])x$($matches[2])" } else { 'unknown' }
$fps = if ($text -match '= ([\d.]+) fps') { [double]$matches[1] } else { 0.0 }
$changed = if ($text -match 'changed pixels total: (\d+)') { [int]$matches[1] } else { 0 }
$missed = if ($text -match 'NOT in reported rects \(missed\): (\d+)') { [int]$matches[1] } else { -1 }

Add-Result 'captured resolution' ($res -eq "${ExpectWidth}x${ExpectHeight}") $res
Add-Result "fps >= $MinFps" ($fps -ge $MinFps) ('{0:N1} fps over {1}s' -f $fps, $Seconds)
Add-Result 'workload visible' ($changed -gt 0) "$changed changed px"
Add-Result 'no damage outside reported rects' ($missed -eq 0) "$missed missed px"

$results | Format-Table -AutoSize
$failed = @($results | Where-Object { -not $_.Ok })
if ($failed.Count -gt 0) {
    Write-Host "FAIL - $($failed.Count) check(s) failed (log: $log)"
    exit 1
}
Write-Host "PASS - virtual display loaded and captured cleanly (log: $log)"
exit 0
