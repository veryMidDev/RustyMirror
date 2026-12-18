# Installs Virtual Display Driver (VDD) 26.12.3, x64 driver-only package,
# following the upstream manual-install guide:
#   https://github.com/VirtualDrivers/Virtual-Display-Driver/wiki/Installation
# and the release page:
#   https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3
#
# Manual install = copy package to C:\VirtualDisplayDriver, configure
# vdd_settings.xml, then add the root display device from the INF (Device
# Manager "Add legacy hardware"). This script does the same steps
# programmatically: pnputil /add-driver, then the devcon `install`
# equivalent (cmds.cpp cmdInstall) because this pnputil has no /add-device.
#
# Usage (elevated):
#   powershell -ExecutionPolicy Bypass -File scripts\install-vdd.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\install-vdd.ps1 -VerifyOnly
#
# Uninstall: pnputil /remove-device ROOT\DISPLAY\<n> ; then
#            pnputil /delete-driver <oem#>.inf /uninstall
param(
    [string]$SettingsXml = (Join-Path $PSScriptRoot 'vdd_settings.xml'),
    [switch]$VerifyOnly
)
$ErrorActionPreference = 'Stop'
$dest = 'C:\VirtualDisplayDriver'
$inf = Join-Path $dest 'MttVDD.inf'

function Fail($m) { Write-Host "FAIL: $m" -ForegroundColor Red; exit 1 }

function Show-State {
    Write-Host '--- devices (Display class) ---'
    pnputil /enum-devices /class Display
    Write-Host '--- screens ---'
    Add-Type -AssemblyName System.Windows.Forms
    [System.Windows.Forms.Screen]::AllScreens | ForEach-Object {
        '{0} {1}x{2} at {3},{4} primary={5}' -f $_.DeviceName, $_.Bounds.Width,
            $_.Bounds.Height, $_.Bounds.X, $_.Bounds.Y, $_.Primary
    }
}

if ($VerifyOnly) { Show-State; exit 0 }

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).
    IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { Fail 'run elevated (administrator)' }
if (-not (Test-Path $SettingsXml)) { Fail "settings XML not found: $SettingsXml" }

# 1. Fetch the pinned release and verify it against the hash recorded in
#    docs/D1-capture.md (release assets are Authenticode-signed by
#    SignPath Foundation; the catalog covers the INF).
$sha = '9238068C6288E05445381E7BFB111D71E1A554D44F5F9293D5156D181C83C066'
$url = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/26.12.3/VirtualDisplayDriver-x64.Driver.Only.zip'
$tmp = Join-Path $env:TEMP "vdd-26.12.3"
$zip = Join-Path $tmp 'VirtualDisplayDriver-x64.Driver.Only.zip'
$pkg = Join-Path $tmp 'pkg'
if (-not (Test-Path $zip)) {
    New-Item -ItemType Directory -Force $tmp | Out-Null
    Invoke-WebRequest $url -OutFile $zip -Headers @{ 'User-Agent' = 'RustyMirror' }
}
$got = (Get-FileHash $zip -Algorithm SHA256).Hash
if ($got -ne $sha) { Fail "sha256 mismatch: got $got expected $sha" }
if (-not (Test-Path (Join-Path $pkg 'MttVDD.inf'))) {
    Expand-Archive $zip -DestinationPath $pkg -Force
}

# 2. Verify signatures before touching the driver store.
foreach ($f in 'MttVDD.dll', 'MttVDD.cat') {
    $sig = Get-AuthenticodeSignature (Join-Path $pkg $f)
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'SignPath Foundation') {
        Fail "$f signature $($sig.Status) / $($sig.SignerCertificate.Subject)"
    }
}

# 3. Copy the package, then drop in the RustyMirror settings (2400x1080@60,
#    one monitor). The driver reads this at load time.
New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item (Join-Path $pkg 'MttVDD.*') $dest -Force
Copy-Item $SettingsXml (Join-Path $dest 'vdd_settings.xml') -Force

# 4. Add the driver package to the store.
$out = pnputil /add-driver $inf /install 2>&1 | Out-String
Write-Host $out
if ($LASTEXITCODE -ne 0) { Fail "pnputil /add-driver exit $LASTEXITCODE" }

# 5. Create the root devnode and bind the driver, unless one exists.
$existing = Get-PnpDevice -ErrorAction SilentlyContinue |
    Where-Object { $_.InstanceId -like '*MttVDD*' -or $_.FriendlyName -eq 'Virtual Display Driver' }
if ($existing) {
    Write-Host "device present: $($existing.InstanceId) - restarting"
    pnputil /restart-device "$($existing.InstanceId)"
} else {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class VddBind {
    const int DICD_GENERATE_ID = 0x1;
    const int SPDRP_HARDWAREID = 0x1;
    const int DIF_REGISTERDEVICE = 0x19;
    const uint INSTALLFLAG_FORCE = 0x1;
    const int MAX_CLASS_NAME_LEN = 32;
    [StructLayout(LayoutKind.Sequential)]
    public struct SP_DEVINFO_DATA { public uint cbSize; public Guid ClassGuid; public uint DevInst; public IntPtr Reserved; }
    [DllImport("setupapi.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool SetupDiGetINFClassW(string inf, out Guid cls, char[] className, int size, IntPtr reserved);
    [DllImport("setupapi.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid g, IntPtr hwnd);
    [DllImport("setupapi.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool SetupDiCreateDeviceInfoW(IntPtr s, string name, ref Guid g, IntPtr desc, IntPtr hwnd, int flags, ref SP_DEVINFO_DATA d);
    [DllImport("setupapi.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool SetupDiSetDeviceRegistryPropertyW(IntPtr s, ref SP_DEVINFO_DATA d, int prop, byte[] buf, int size);
    [DllImport("setupapi.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool SetupDiCallClassInstaller(int fn, IntPtr s, ref SP_DEVINFO_DATA d);
    [DllImport("setupapi.dll", SetLastError=true)]
    static extern bool SetupDiDestroyDeviceInfoList(IntPtr s);
    [DllImport("newdev.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool UpdateDriverForPlugAndPlayDevicesW(IntPtr hwnd, string hwid, string inf, uint flags, out bool reboot);
    public static string Install(string infPath, string hwid) {
        Guid cls; char[] name = new char[MAX_CLASS_NAME_LEN];
        if (!SetupDiGetINFClassW(infPath, out cls, name, MAX_CLASS_NAME_LEN, IntPtr.Zero))
            return "GetINFClass err=" + Marshal.GetLastWin32Error();
        string className = new string(name).TrimEnd('\0');
        IntPtr set = SetupDiCreateDeviceInfoList(ref cls, IntPtr.Zero);
        if (set == IntPtr.Zero || set == new IntPtr(-1)) return "CreateDeviceInfoList err=" + Marshal.GetLastWin32Error();
        var d = new SP_DEVINFO_DATA();
        d.cbSize = (uint)Marshal.SizeOf(typeof(SP_DEVINFO_DATA));
        if (!SetupDiCreateDeviceInfoW(set, className, ref cls, IntPtr.Zero, IntPtr.Zero, DICD_GENERATE_ID, ref d)) {
            int e = Marshal.GetLastWin32Error(); SetupDiDestroyDeviceInfoList(set); return "CreateDeviceInfo err=" + e;
        }
        // Double-null-terminated multi-sz, as devcon does.
        byte[] buf = System.Text.Encoding.Unicode.GetBytes(hwid + "\0\0");
        if (!SetupDiSetDeviceRegistryPropertyW(set, ref d, SPDRP_HARDWAREID, buf, buf.Length)) {
            int e = Marshal.GetLastWin32Error(); SetupDiDestroyDeviceInfoList(set); return "SetHardwareId err=" + e;
        }
        if (!SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, ref d)) {
            int e = Marshal.GetLastWin32Error(); SetupDiDestroyDeviceInfoList(set); return "RegisterDevice err=" + e;
        }
        SetupDiDestroyDeviceInfoList(set);
        bool reboot;
        if (!UpdateDriverForPlugAndPlayDevicesW(IntPtr.Zero, hwid, infPath, INSTALLFLAG_FORCE, out reboot))
            return "UpdateDriver err=" + Marshal.GetLastWin32Error();
        return "OK rebootRequired=" + reboot;
    }
}
'@
    $r = [VddBind]::Install($inf, 'Root\MttVDD')
    Write-Host "bind: $r"
    if ($r -notmatch '^OK') { Fail $r }
}

Start-Sleep -Seconds 3
Show-State
