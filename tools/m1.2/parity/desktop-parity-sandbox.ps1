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
$libnodeCandidates = @(
    (Join-Path (Split-Path $nativeSource) 'libnode.dll'),
    "$repo\target\debug\libnode.dll",
    "$repo\target\libnode-v24.10.0\libnode.dll"
)
$libnodeSource = $libnodeCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (-not $libnodeSource) { throw "Missing libnode.dll (checked: $($libnodeCandidates -join ', '))" }
Copy-Item -LiteralPath $libnodeSource "$stage\libnode.dll"
Copy-Item "$PSScriptRoot\desktop-parity-guest.py","$PSScriptRoot\desktop-parity-ready.mjs","$PSScriptRoot\dom-bounds-extractor.mjs" "$stage\tools\m1.2\parity"
Copy-Item "$shared\desktop_job.py" "$stage\tools\m1.4"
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
    public static extern bool IsWindowVisible(IntPtr hwnd);

    [DllImport("user32.dll")]
    public static extern bool IsZoomed(IntPtr hwnd);

    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hwnd, int nCmdShow);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint lpdwProcessId);

    public delegate bool EnumWindowsProc(IntPtr hwnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hwnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr hwnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

    public static IntPtr FindClientWindow(uint pid, IntPtr fallback) {
        IntPtr best = IntPtr.Zero;
        long bestArea = -1;
        EnumWindows((hwnd, lParam) => {
            uint wpid = 0;
            GetWindowThreadProcessId(hwnd, out wpid);
            if (wpid != pid || !IsWindowVisible(hwnd)) return true;
            RECT r;
            if (!GetWindowRect(hwnd, out r)) return true;
            long w = Math.Max(0, r.Right - r.Left);
            long h = Math.Max(0, r.Bottom - r.Top);
            long area = w * h;
            if (area > bestArea) {
                bestArea = area;
                best = hwnd;
            }
            return true;
        }, IntPtr.Zero);
        return best != IntPtr.Zero ? best : fallback;
    }

    public static string MaximizeClient(int pid, IntPtr fallback) {
        try { SetProcessDpiAwarenessContext((IntPtr)(-4)); } catch {}
        IntPtr hwnd = FindClientWindow((uint)pid, fallback);
        if (hwnd == IntPtr.Zero) return null;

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
        RECT before;
        GetWindowRect(hwnd, out before);
        int targetW = Math.Max(workW, (int)Math.Round(1200.0 * Math.Max(96u, GetDpiForWindow(hwnd)) / 96.0));
        int targetH = Math.Max(workH, (int)Math.Round(720.0 * Math.Max(96u, GetDpiForWindow(hwnd)) / 96.0));
        targetW = Math.Min(workW, targetW);
        targetH = Math.Min(workH, targetH);
        SetWindowPos(hwnd, IntPtr.Zero, workLeft, workTop, targetW, targetH, 0x0014);
        ShowWindow(hwnd, 3);
        RECT after;
        GetWindowRect(hwnd, out after);
        bool zoomed = IsZoomed(hwnd);
        int afterW = after.Right - after.Left;
        int afterH = after.Bottom - after.Top;
        bool wideEnough = zoomed || (afterW >= workW - 20 && afterH >= workH - 20);
        uint dpi = GetDpiForWindow(hwnd);
        if (dpi == 0) dpi = GetDpiForSystem();
        if (dpi == 0) dpi = 96;
        return string.Format(
            "{{\"ok\":{0},\"hwnd\":{1},\"dpi\":{2},\"zoomed\":{3},\"workArea\":[{4},{5},{6},{7}],\"before\":[{8},{9},{10},{11}],\"after\":[{12},{13},{14},{15}]}}",
            wideEnough ? "true" : "false",
            hwnd.ToInt64(),
            dpi,
            zoomed ? "true" : "false",
            workLeft, workTop, workLeft + workW, workTop + workH,
            before.Left, before.Top, before.Right, before.Bottom,
            after.Left, after.Top, after.Right, after.Bottom
        );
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
    if ($client -and (Test-Path "$out\display-ready.txt") -and !$resized -and $resizeAttempts -lt 8) {
        $client.Refresh()
        $diag = [Win32SandboxWindow]::MaximizeClient($client.Id, $client.MainWindowHandle)
        if ($diag) {
            $diag | Set-Content "$out\host-display.json" -Encoding utf8
            $parsed = $diag | ConvertFrom-Json
            if ($parsed.ok) {
                $diag | Set-Content "$out\host-resized.txt" -Encoding utf8
                $resized = $true
            }
            $resizeAttempts++
        }
    } elseif ($client -and (Test-Path "$out\setup.log") -and !$resized -and !(Test-Path "$out\display-ready.txt")) {
        $client.Refresh()
        [void][Win32SandboxWindow]::MaximizeClient($client.Id, $client.MainWindowHandle)
    }
    Start-Sleep -Milliseconds 700
}
if ($client -and !(Test-Path "$out\host-resized.txt") -and (Test-Path "$out\host-display.json")) {
    Copy-Item "$out\host-display.json" "$out\host-resized.txt" -Force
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
$bboxExit = 0
if (Get-ChildItem "$out\*-bounds.json" -ErrorAction SilentlyContinue) {
    & node "$PSScriptRoot\bbox-parity.mjs" batch $out
    $bboxExit = $LASTEXITCODE
}
& "$python\python.exe" -B -X utf8 "$PSScriptRoot\desktop-parity-report.py" $out
$reportExit = $LASTEXITCODE
if ($reportExit -or $bboxExit -or [int](Get-Content "$out\exit.txt")) { throw "Parity incomplete or failed, see $out\index.html" }
