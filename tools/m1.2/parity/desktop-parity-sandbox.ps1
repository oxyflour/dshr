param([string]$NativeBinary = '')
# Stage only the fixture and binaries. Never share the user's DSH profile.
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..\..\..").Path
$shared = "$repo\tools\m1.4"
$root = Join-Path $repo ('.tmp\desktop-parity\' + [guid]::NewGuid().ToString('N'))
$stage = "$root\input"
$out = "$root\output"
$official = if ($env:DSHR_DESKTOP_DSH) { Split-Path $env:DSHR_DESKTOP_DSH } elseif (Test-Path "$repo\target\uc\desktop\DeepSeek Harness.exe") { "$repo\target\uc\desktop" } else { "$HOME\AppData\Local\Programs\DeepSeek Harness" }
if (Get-Process WindowsSandboxClient -ErrorAction SilentlyContinue) { throw 'An existing Sandbox session is open' }
New-Item -ItemType Directory -Path $out,"$stage\tools\m1.2\parity","$stage\tools\m1.4","$stage\tools\dsh","$stage\tools\m0.5","$stage\tools\uc","$stage\crates\desktop\compat","$stage\docs\progress\evidence\m0.1" | Out-Null
Write-Host $out
$nativeSource = if ($NativeBinary) { (Resolve-Path -LiteralPath $NativeBinary).Path } else { "$repo\target\debug\dshr.exe" }
Copy-Item $nativeSource "$stage\dshr.exe"
Copy-Item "$PSScriptRoot\desktop-parity-guest.py","$PSScriptRoot\desktop-parity-ready.mjs","$PSScriptRoot\dom-bounds-extractor.mjs" "$stage\tools\m1.2\parity"
Copy-Item "$shared\desktop_job.py","$shared\desktop_input.py" "$stage\tools\m1.4"
$src = New-Item -ItemType Directory -Path "$stage\crates\plugin-host\src"
foreach ($module in 'code_highlight','executor-protocol','call-frame','attachments') {
    Copy-Item "$repo\crates\plugin-host\src\$module.mjs" $src.FullName
}
Copy-Item "$shared\desktop-startup-fixture.mjs","$shared\desktop-renderer.mjs" "$stage\tools\m1.4"
Copy-Item "$repo\tools\dsh\desktop-asar.mjs" "$stage\tools\dsh"
Copy-Item "$repo\tools\m0.5\session-history-fixture.mjs" "$stage\tools\m0.5"
Copy-Item "$repo\tools\uc\registry.json" "$stage\tools\uc"
Copy-Item "$repo\crates\desktop\compat\desktop-index-0.3.json" "$stage\crates\desktop\compat"
Copy-Item "$repo\docs\progress\evidence\m0.1\baseline.json" "$stage\docs\progress\evidence\m0.1"
Copy-Item (Get-Command node.exe).Source $stage
$python = if (Test-Path C:\Python312\python.exe) { 'C:\Python312' } else { Split-Path (Get-Command python.exe).Source }
function Copy-TestRuntime($source, $dest, $excluded) {
    robocopy $source $dest /E /XJ /R:1 /W:1 /XD $excluded /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Copy failed: $source" }
}
Copy-TestRuntime $python "$stage\python" @('site-packages','__pycache__','test','Doc','Scripts','libs','include','tcl')
Copy-TestRuntime "$python\Lib\site-packages\PIL" "$stage\PIL" @('__pycache__')
Copy-Item "$env:windir\System32\vcruntime140*.dll","$env:windir\System32\msvcp140*.dll" $stage -Exclude '*d.dll'
# GPUI debug builds load shaders relative to the compile-time crate directory.
$shader = (Resolve-Path "$repo\target\m1-core-cargo-home\registry\src\*\gpui-0.2.2\src\platform\windows").Path
Copy-Item "$shader\*.hlsl" $stage
$shader | Set-Content "$stage\shader-path.txt" -Encoding utf8
# One sequential transfer avoids thousands of round trips to the mapped drive.
tar.exe -cf "$stage\official.tar" -C $official .
if ($LASTEXITCODE) { throw 'Cannot stage official release' }
@'
@echo off
cd /d C:\
mkdir C:\DSH
tar.exe -xf C:\Input\official.tar -C C:\DSH > C:\Result\setup.log 2>&1
if errorlevel 1 goto failed
robocopy C:\Input C:\Run /E /XF official.tar /R:1 /W:1 /NFL /NDL >> C:\Result\setup.log
if errorlevel 8 goto failed
cd /d C:\Run
set PATH=C:\Run;%PATH%
set PYTHONPATH=C:\Run;C:\Run\tools\m1.4
python\python.exe -B -u -X utf8 tools\m1.2\parity\desktop-parity-guest.py > C:\Result\guest.log 2>&1
:failed
echo %errorlevel% > C:\Result\exit.txt
shutdown /s /t 0
'@ | Set-Content "$stage\start.cmd" -Encoding ascii
$maps = foreach ($pair in @(@($stage,'Input'),@($out,'Result'))) {
    $path = [Security.SecurityElement]::Escape($pair[0])
    $ro = if ($pair[1] -eq 'Result') { 'false' } else { 'true' }
    "<MappedFolder><HostFolder>$path</HostFolder><SandboxFolder>C:\$($pair[1])</SandboxFolder><ReadOnly>$ro</ReadOnly></MappedFolder>"
}
@"
<Configuration>
<Networking>Disable</Networking><ClipboardRedirection>Disable</ClipboardRedirection>
<MappedFolders>$maps</MappedFolders>
<LogonCommand><Command>cmd.exe /c C:\Input\start.cmd</Command></LogonCommand>
</Configuration>
"@ | Set-Content "$root\parity.wsb" -Encoding utf8
if (-not ('Win32SandboxWindow' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class Win32SandboxWindow {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Auto)]
    public struct MONITORINFO {
        public int cbSize;
        public RECT rcMonitor;
        public RECT rcWork;
        public uint dwFlags;
    }

    [DllImport("user32.dll")]
    public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr value);

    [DllImport("user32.dll")]
    public static extern uint GetDpiForWindow(IntPtr hwnd);

    [DllImport("user32.dll")]
    public static extern uint GetDpiForSystem();

    [DllImport("user32.dll")]
    public static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint dwFlags);

    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    public static extern bool GetMonitorInfo(IntPtr hMonitor, ref MONITORINFO lpmi);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hwnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr hwnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

    public static bool EnsureWide(IntPtr hwnd) {
        if (hwnd == IntPtr.Zero) return false;
        try { SetProcessDpiAwarenessContext((IntPtr)(-4)); } catch {}
        uint dpi = GetDpiForWindow(hwnd);
        if (dpi == 0) dpi = GetDpiForSystem();
        if (dpi == 0) dpi = 96;

        IntPtr mon = MonitorFromWindow(hwnd, 2);
        MONITORINFO mi = new MONITORINFO();
        mi.cbSize = Marshal.SizeOf(typeof(MONITORINFO));
        int workLeft = 0, workTop = 0, workW = 2048, workH = 1280;
        if (mon != IntPtr.Zero && GetMonitorInfo(mon, ref mi)) {
            workLeft = mi.rcWork.Left;
            workTop = mi.rcWork.Top;
            workW = mi.rcWork.Right - mi.rcWork.Left;
            workH = mi.rcWork.Bottom - mi.rcWork.Top;
        }
        int targetW = Math.Min(workW, Math.Max(2040, (int)Math.Round(1180.0 * dpi / 96.0)));
        int targetH = Math.Min(workH, Math.Max(1240, (int)Math.Round(720.0 * dpi / 96.0)));
        RECT wr;
        if (GetWindowRect(hwnd, out wr) && (wr.Right - wr.Left) >= targetW - 40 && (wr.Bottom - wr.Top) >= targetH - 40) {
            return true;
        }
        int x = workLeft + Math.Max(0, (workW - targetW) / 2);
        int y = workTop + Math.Max(0, (workH - targetH) / 2);
        SetWindowPos(hwnd, IntPtr.Zero, x, y, targetW, targetH, 0x0014);
        return GetWindowRect(hwnd, out wr) && (wr.Right - wr.Left) >= targetW - 40;
    }
}
'@ | Out-Null
}
Start-Process "$env:windir\System32\WindowsSandbox.exe" -ArgumentList ('"' + "$root\parity.wsb" + '"') -WindowStyle Hidden
$end = (Get-Date).AddMinutes(6)
$client = $null
$resizeAttempts = 0
$resized = $false
while (!(Test-Path "$out\exit.txt") -and (Get-Date) -lt $end) {
    if (!$client) { $client = Get-Process WindowsSandboxClient -ErrorAction SilentlyContinue | Select-Object -First 1 }
    if ($client -and !$resized -and $resizeAttempts -lt 5) {
        $client.Refresh()
        if ($client.MainWindowHandle -ne [IntPtr]::Zero) {
            $resized = [Win32SandboxWindow]::EnsureWide($client.MainWindowHandle)
            $resizeAttempts++
        }
    }
    Start-Sleep 2
}
if (!(Test-Path "$out\exit.txt")) { throw "Sandbox timeout, see $out" }
if ($client -and !$client.WaitForExit(5000)) {
    $client.Refresh()
    if (!$client.HasExited) { [void]$client.CloseMainWindow() }
}
# Drop only this batch's private staging tree, never the writable evidence directory.
if ((Resolve-Path -LiteralPath $stage).Path -eq "$root\input" -and
    $root.StartsWith("$repo\.tmp\desktop-parity\") -and !(Get-Item -LiteralPath $stage).LinkType) {
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        try {
            Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction Stop
            break
        } catch {
            if ($attempt -eq 4) { Write-Warning $_ } else { Start-Sleep 1 }
        }
    }
}
Get-Content "$out\guest.log" -ErrorAction SilentlyContinue
& "$python\python.exe" -B -X utf8 "$PSScriptRoot\desktop-parity-report.py" $out
$reportExit = $LASTEXITCODE
if (Get-ChildItem "$out\*-bounds.json" -ErrorAction SilentlyContinue) {
    & node "$PSScriptRoot\bbox-parity.mjs" batch $out
}
if ($reportExit -or [int](Get-Content "$out\exit.txt")) { throw "Parity incomplete or failed, see $out\index.html" }
