# Phase 3 USB acceptance run (personal ADB MVP).
#
# Requires: release host `serve.exe`, Android `rm-harness` binary, a device
# attached by USB with USB debugging authorized, and its serial below.
# The phone reaches the host listener via `adb reverse tcp:47000 tcp:47000`.
#
# Scenarios:
#   workloads    static-editor -> terminal -> scroll -> fullscreen -> static,
#                with per-second harness stats and exact framebuffer hashes
#   backpressure same scroll stream with a slow device decoder (40 ms/frame)
#                so the host must coalesce/drop stale captures
#   reconnect    tunnel removed + host listener restarted; harness retries and
#                resumes with a fresh keyframe (host identity kept stable)
#
# Logs are written to -OutDir (git-ignored target/ by default). ASCII only:
# Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
param(
    [string]$Serial = 'e3e6b6e3',
    [int]$OutputIndex = 2,
    [int]$Port = 47000,
    [string]$HarnessPath = '/data/local/tmp/rm-harness',
    [string]$HarnessExe = 'target\aarch64-linux-android\release\rm-harness',
    [string]$ServeExe = 'target\release\serve.exe',
    [string]$OutDir = 'target\phase3-evidence',
    [ValidateSet('all', 'workloads', 'backpressure', 'reconnect')]
    [string]$Scenario = 'all',
    [switch]$Push
)

$ErrorActionPreference = 'Stop'
$adb = 'adb'
$serveExePath = (Resolve-Path $ServeExe).Path
$workloadScript = Join-Path $PSScriptRoot 'phase2-workloads.ps1'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$script:Tracked = New-Object System.Collections.ArrayList
$script:IdFile = $null

if ($Push) {
    & $adb -s $Serial push $HarnessExe $HarnessPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'adb push failed' }
    & $adb -s $Serial shell "chmod +x $HarnessPath"
    if ($LASTEXITCODE -ne 0) { throw 'adb chmod failed' }
}

function Track([System.Diagnostics.Process]$Proc) {
    [void]$script:Tracked.Add($Proc)
    return $Proc
}

function Adb-EnsureReverse {
    & $adb -s $Serial reverse "tcp:$Port" "tcp:$Port" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "adb reverse tcp:$Port failed" }
}

function Adb-RemoveReverse {
    & $adb -s $Serial reverse --remove "tcp:$Port" 2>$null | Out-Null
}

function Start-Serve {
    param([string]$Tag, [string[]]$Extra = @())
    $log = Join-Path $OutDir "serve-$Tag.log"
    $err = Join-Path $OutDir "serve-$Tag.err"
    Remove-Item $log, $err -ErrorAction SilentlyContinue
    $argList = @('--output', "$OutputIndex", '--port', "$Port") + $Extra
    $proc = Track (Start-Process -FilePath $serveExePath -ArgumentList $argList `
        -RedirectStandardOutput $log -RedirectStandardError $err -PassThru -NoNewWindow)
    $fp = $null
    $tok = $null
    for ($i = 0; $i -lt 150; $i++) {
        Start-Sleep -Milliseconds 100
        if ($proc.HasExited) { break }
        if (Test-Path $log) {
            $text = [string](Get-Content $log -Raw -ErrorAction SilentlyContinue)
            $fp = [regex]::Match($text, '(?m)^SERVE fingerprint=([0-9a-f]{64})\s*$').Groups[1].Value
            $tok = [regex]::Match($text, '(?m)^SERVE token=([0-9a-f]{32})\s*$').Groups[1].Value
            if ($fp -and $tok) { break }
        }
    }
    if (-not $fp -or -not $tok) {
        if (Test-Path $log) { Get-Content $log }
        if (Test-Path $err) { Get-Content $err }
        throw "serve ($Tag) did not print fingerprint + token"
    }
    return [pscustomobject]@{
        Proc = $proc
        Log = $log
        Err = $err
        Fingerprint = "$fp"
        Token = "$tok"
    }
}

function Start-Harness {
    param(
        [string]$Label,
        [int]$DurationMs,
        [string]$Fingerprint,
        [string]$Token,
        [string[]]$Extra = @()
    )
    $log = Join-Path $OutDir "harness-$Label.log"
    $err = Join-Path $OutDir "harness-$Label.err"
    Remove-Item $log, $err -ErrorAction SilentlyContinue
    $argList = @('-s', $Serial, 'shell', $HarnessPath,
        '--fingerprint', $Fingerprint, '--token', $Token,
        '--duration-ms', "$DurationMs", '--stats-every-ms', '1000',
        '--label', $Label) + $Extra
    $proc = Track (Start-Process -FilePath $adb -ArgumentList $argList `
        -RedirectStandardOutput $log -RedirectStandardError $err -PassThru -NoNewWindow)
    return [pscustomobject]@{ Proc = $proc; Log = $log; Err = $err }
}

function Start-Workload {
    param([string]$Mode, [int]$Seconds)
    $tag = "$Mode-$Seconds"
    $out = Join-Path $OutDir "workload-$tag.out"
    $err = Join-Path $OutDir "workload-$tag.err"
    Remove-Item $out, $err -ErrorAction SilentlyContinue
    $proc = Track (Start-Process -FilePath 'powershell' -ArgumentList @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $workloadScript,
        '-Mode', $Mode, '-Seconds', "$Seconds") `
        -RedirectStandardOutput $out -RedirectStandardError $err -PassThru -NoNewWindow)
    # Cache the handle before the process exits so PowerShell populates
    # ExitCode reliably; a later check fails the scenario on a bad exit.
    try { [void]$proc.Handle } catch {}
    return [pscustomobject]@{ Proc = $proc; Err = $err; Mode = $Mode }
}

function Wait-Workload($Workload, [int]$TimeoutMs = 20000) {
    if (-not $Workload.Proc.WaitForExit($TimeoutMs)) {
        try { $Workload.Proc.Kill() } catch {}
        throw "workload $($Workload.Mode) did not exit"
    }
    if ($Workload.Proc.ExitCode -ne 0) {
        if (Test-Path $Workload.Err) { Get-Content $Workload.Err }
        throw "workload $($Workload.Mode) exited $($Workload.Proc.ExitCode)"
    }
    if ((Test-Path $Workload.Err) -and ((Get-Item $Workload.Err).Length -gt 0)) {
        Write-Host "workload $($Workload.Mode) stderr:"
        Get-Content $Workload.Err
    }
    Write-Host ("workload {0} done at t={1:n1}s" -f $Workload.Mode, ((Get-Date) - $script:T0).TotalSeconds)
}

function Invoke-Workload([string]$Mode, [int]$Seconds) {
    $w = Start-Workload -Mode $Mode -Seconds $Seconds
    Wait-Workload $w -TimeoutMs (($Seconds + 20) * 1000)
}

function Wait-Proc($Proc, [int]$TimeoutMs, [string]$What) {
    if (-not $Proc.WaitForExit($TimeoutMs)) {
        try { $Proc.Kill() } catch {}
        throw "$What did not exit within $TimeoutMs ms"
    }
}

function Stop-Tracked {
    foreach ($p in $script:Tracked) {
        try {
            if (-not $p.HasExited) { $p.Kill() }
        } catch {}
    }
    $script:Tracked.Clear()
    if ($script:IdFile) {
        Remove-Item $script:IdFile -ErrorAction SilentlyContinue
    }
}

function Run-Workloads {
    Write-Host '=== scenario: workloads ==='
    Adb-EnsureReverse
    $s = Start-Serve -Tag 'workloads' -Extra @('--once')
    $h = Start-Harness -Label 'usb-workloads' -DurationMs 36000 -Fingerprint $s.Fingerprint -Token $s.Token
    Start-Sleep -Milliseconds 1500
    Invoke-Workload 'static-editor' 8
    Invoke-Workload 'terminal' 8
    Invoke-Workload 'scroll' 7
    Invoke-Workload 'fullscreen' 4
    # Cover the taskbar for the idle tail so the final screen is static.
    $tail = Start-Workload -Mode 'static-editor' -Seconds 30
    Wait-Proc $h.Proc -TimeoutMs 20000 -What 'harness workloads'
    try { if (-not $tail.Proc.HasExited) { $tail.Proc.Kill() } } catch {}
    Wait-Proc $s.Proc -TimeoutMs 10000 -What 'serve workloads'
    Write-Host "workloads: serve=$($s.Log) harness=$($h.Log)"
}

function Run-Backpressure {
    Write-Host '=== scenario: backpressure (slow client) ==='
    Adb-EnsureReverse
    $s = Start-Serve -Tag 'backpressure' -Extra @('--once')
    $h = Start-Harness -Label 'usb-slowclient' -DurationMs 18000 -Fingerprint $s.Fingerprint -Token $s.Token `
        -Extra @('--decode-delay-ms', '40')
    Start-Sleep -Milliseconds 1000
    Invoke-Workload 'scroll' 7
    # Keep a full-screen static frame up across the harness deadline so the
    # client can drain the bounded pipeline before the final hash is taken.
    $tail = Start-Workload -Mode 'static-editor' -Seconds 30
    Wait-Proc $h.Proc -TimeoutMs 25000 -What 'harness backpressure'
    try { if (-not $tail.Proc.HasExited) { $tail.Proc.Kill() } } catch {}
    Wait-Proc $s.Proc -TimeoutMs 10000 -What 'serve backpressure'
    Write-Host "backpressure: serve=$($s.Log) harness=$($h.Log)"
}

function Run-Reconnect {
    Write-Host '=== scenario: reconnect ==='
    $idFile = Join-Path $OutDir 'host-identity.txt'
    $script:IdFile = $idFile
    Remove-Item $idFile -ErrorAction SilentlyContinue
    Adb-EnsureReverse
    $s1 = Start-Serve -Tag 'reconnect1' -Extra @('--identity-file', $idFile)
    $h = Start-Harness -Label 'usb-reconnect' -DurationMs 24000 -Fingerprint $s1.Fingerprint -Token $s1.Token
    Start-Sleep -Milliseconds 2000
    Invoke-Workload 'fullscreen' 2
    # Simulate unplug: remove the device-side tunnel, then stop the host.
    # (Removing the reverse mapping alone leaves the established socket open;
    # stopping the listener tears down the active session.)
    Adb-RemoveReverse
    try { if (-not $s1.Proc.HasExited) { $s1.Proc.Kill() } } catch {}
    Write-Host ("tunnel down at t={0:n1}s" -f ((Get-Date) - $script:T0).TotalSeconds)
    Start-Sleep -Seconds 4
    $s2 = Start-Serve -Tag 'reconnect2' -Extra @('--identity-file', $idFile, '--token', $s1.Token)
    if ($s2.Fingerprint -ne $s1.Fingerprint) {
        throw "identity file did not preserve the pinned fingerprint"
    }
    Write-Host "reconnect: fingerprint_stable=true"
    Adb-EnsureReverse
    Write-Host ("tunnel restored at t={0:n1}s" -f ((Get-Date) - $script:T0).TotalSeconds)
    Start-Sleep -Seconds 1
    Invoke-Workload 'fullscreen' 2
    $tail = Start-Workload -Mode 'static-editor' -Seconds 30
    Wait-Proc $h.Proc -TimeoutMs 25000 -What 'harness reconnect'
    try { if (-not $tail.Proc.HasExited) { $tail.Proc.Kill() } } catch {}
    try { if (-not $s2.Proc.HasExited) { $s2.Proc.Kill() } } catch {}
    Write-Host "reconnect: serve1=$($s1.Log) serve2=$($s2.Log) harness=$($h.Log)"
}

$script:T0 = Get-Date
try {
    if ($Scenario -eq 'all' -or $Scenario -eq 'workloads') { Run-Workloads }
    if ($Scenario -eq 'all' -or $Scenario -eq 'backpressure') { Run-Backpressure }
    if ($Scenario -eq 'all' -or $Scenario -eq 'reconnect') { Run-Reconnect }
} finally {
    Stop-Tracked
}
Write-Host 'phase3 acceptance scenarios finished'
