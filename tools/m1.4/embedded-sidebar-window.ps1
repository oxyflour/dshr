param(
    [Parameter(Mandatory)][int]$ProcessId,
    [Parameter(Mandatory)][string]$Executable,
    [ValidateSet('inspect', 'resize', 'click', 'capture', 'type', 'close')][string]$Action = 'inspect',
    [int]$X,
    [int]$Y,
    [string]$Text,
    [string]$CapturePath,
    [int]$ExtraProcessId
)
$ErrorActionPreference = 'Stop'
if ((Get-Process -Id $ProcessId).Path -ne (Resolve-Path -LiteralPath $Executable).Path) {
    throw 'PID does not match the prototype executable.'
}
Add-Type @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

public static class SidebarProbe {
    public delegate bool Enumerate(IntPtr window, IntPtr state);
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    struct ProcessEntry {
        public uint size, usage, pid;
        public UIntPtr heap;
        public uint module, threads, parent;
        public int priority;
        public uint flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=260)] public string executable;
    }

    [DllImport("user32.dll")] static extern bool EnumWindows(Enumerate callback, IntPtr state);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, Enumerate callback, IntPtr state);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr window, StringBuilder value, int length);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder value, int length);
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect bounds);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll", SetLastError=true)] public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll", SetLastError=true)] public static extern bool PostMessage(IntPtr window, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Process32FirstW(IntPtr snapshot, ref ProcessEntry entry);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Process32NextW(IntPtr snapshot, ref ProcessEntry entry);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);

    static string WindowClass(IntPtr window) {
        var name = new StringBuilder(100);
        GetClassName(window, name, name.Capacity);
        return name.ToString();
    }

    static bool IsChromium(string name) {
        return name.StartsWith("Chrome_WidgetWin_", StringComparison.Ordinal) || name == "CefBrowserWindow";
    }

    public static object[] Windows(uint owner) {
        var windows = new List<object>();
        EnumWindows((window, state) => {
            uint pid;
            GetWindowThreadProcessId(window, out pid);
            if (pid != owner || !IsWindowVisible(window)) return true;
            var title = new StringBuilder(240);
            GetWindowText(window, title, title.Capacity);
            var views = new List<object>();
            var childClasses = new HashSet<string>();
            EnumChildWindows(window, (child, unused) => {
                var className = WindowClass(child);
                childClasses.Add(className);
                var chromium = IsChromium(className);
                for (var parent = GetParent(child); chromium && parent != IntPtr.Zero && parent != window; parent = GetParent(parent)) {
                    var enclosingClass = WindowClass(parent);
                    if (enclosingClass == "WRY_WEBVIEW" || IsChromium(enclosingClass)) chromium = false;
                }
                if (className == "WRY_WEBVIEW" || chromium) {
                    Rect bounds;
                    if (!GetWindowRect(child, out bounds)) throw new System.ComponentModel.Win32Exception();
                    views.Add(new {
                        handle = child.ToInt64(), visible = IsWindowVisible(child), className, chromium,
                        x = bounds.Left, y = bounds.Top, width = bounds.Right - bounds.Left, height = bounds.Bottom - bounds.Top
                    });
                }
                return true;
            }, IntPtr.Zero);
            windows.Add(new { title = title.ToString(), handle = window.ToInt64(), views = views.ToArray(), childClasses });
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }

    public static object[] Processes(int root) {
        var parents = new Dictionary<int, int>();
        var snapshot = CreateToolhelp32Snapshot(2, 0);
        if (snapshot == new IntPtr(-1)) throw new System.ComponentModel.Win32Exception();
        try {
            var entry = new ProcessEntry { size = (uint)Marshal.SizeOf(typeof(ProcessEntry)) };
            if (Process32FirstW(snapshot, ref entry)) {
                do { parents[(int)entry.pid] = (int)entry.parent; }
                while (Process32NextW(snapshot, ref entry));
            }
        } finally { CloseHandle(snapshot); }
        var owned = new List<object>();
        foreach (var item in parents) {
            var pid = item.Key;
            for (int candidate = pid, depth = 0; depth < 32; depth++) {
                if (candidate == root) {
                    try {
                        using (var process = Process.GetProcessById(pid)) {
                            owned.Add(new { pid = pid, name = process.ProcessName, privateBytes = process.PrivateMemorySize64, workingSet = process.WorkingSet64 });
                        }
                    } catch (ArgumentException) {} catch (InvalidOperationException) {}
                    break;
                }
                if (!parents.TryGetValue(candidate, out candidate) || candidate == 0) break;
            }
        }
        return owned.ToArray();
    }
}
'@
$windows = [SidebarProbe]::Windows($ProcessId)
$main = $windows | Where-Object title -eq 'DSHR' | Select-Object -First 1
if (!$main) { throw 'The GPUI main window is not ready.' }
$window = [IntPtr]$main.handle
$scale = [SidebarProbe]::GetDpiForWindow($window) / 96.0
switch ($Action) {
    'inspect' {
        $processes = @([SidebarProbe]::Processes($ProcessId))
        if ($ExtraProcessId -gt 0) { $processes += @([SidebarProbe]::Processes($ExtraProcessId)) }
        $cefLoaded = @((Get-Process -Id $ProcessId).Modules | Where-Object ModuleName -eq 'libcef.dll').Count -gt 0
        [pscustomobject]@{ windows = @($windows); processes = $processes; cefLoaded = $cefLoaded } |
            ConvertTo-Json -Depth 6 -Compress
    }
    'resize' {
        if (![SidebarProbe]::SetWindowPos($window, [IntPtr]::Zero, 35, 30, [int](1300*$scale), [int](797*$scale), 0x14)) {
            throw 'Could not resize the test window.'
        }
    }
    'click' {
        $point = [IntPtr](([int]($X*$scale) -band 65535) -bor ([int]($Y*$scale) -shl 16))
        foreach ($event in @(@(0x200,0),@(0x201,1),@(0x202,0))) {
            if (![SidebarProbe]::PostMessage($window, $event[0], [IntPtr]$event[1], $point)) {
                throw 'Could not click the owned GPUI window.'
            }
            Start-Sleep -Milliseconds 55
        }
    }
    'capture' {
        Add-Type -AssemblyName System.Drawing
        [void][SidebarProbe]::SetThreadDpiAwarenessContext([IntPtr](-4))
        $rect = [SidebarProbe+Rect]::new()
        if (![SidebarProbe]::GetWindowRect($window,[ref]$rect)) { throw 'No test window bounds.' }
        $bitmap = [Drawing.Bitmap]::new(($rect.Right-$rect.Left),($rect.Bottom-$rect.Top))
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $dc = $graphics.GetHdc()
            try { if (![SidebarProbe]::PrintWindow($window, $dc, 2)) { throw 'Test capture failed.' } }
            finally { $graphics.ReleaseHdc($dc) }
            $bitmap.Save($CapturePath, [Drawing.Imaging.ImageFormat]::Png)
        } finally { $graphics.Dispose(); $bitmap.Dispose() }
    }
    'type' {
        foreach ($char in $Text.ToCharArray()) {
            if (![SidebarProbe]::PostMessage($window, 0x102, [IntPtr][int]$char, [IntPtr]1)) {
                throw 'Could not type in the owned GPUI window.'
            }
        }
        Start-Sleep -Milliseconds 70
        [void][SidebarProbe]::PostMessage($window, 0x100, [IntPtr]13, [IntPtr]1)
        [void][SidebarProbe]::PostMessage($window, 0x101, [IntPtr]13, [IntPtr]0xC0000001)
    }
    'close' { [void][SidebarProbe]::PostMessage($window, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
}
