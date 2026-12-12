"""Run the default debug build with a clean home under a Windows Job.

No mock provider, feature switch, application argument or UI automation.
Observe the first visible responsive top-level window, then close only this PID.
This test covers blank startup through shutdown, not composer readiness.
"""
import _winapi
import ctypes as c
from ctypes import wintypes as wt
import os
from pathlib import Path
import subprocess
import tempfile
import time

exe = Path(__file__).resolve().parents[2] / "target/debug/dshr.exe"
image = exe.read_bytes()
for marker in ("dsh-desktop-host", "dshr-sidebar-host", "DSHR_COMPAT_SCOPE_MODULE",
               "dshr:compat-attach", "__DSHR_SIDEBAR_REQUEST__", "dshr-react-client-",
               "--compat-window"):
    if any(marker.encode(enc) in image for enc in ("ascii", "utf-16le")):
        raise RuntimeError(f"product contains {marker}")
del image

kernel = c.WinDLL("kernel32", use_last_error=True)
user = c.WinDLL("user32", use_last_error=True)
psapi = c.WinDLL("psapi", use_last_error=True)
kernel.CreateJobObjectW.restype = wt.HANDLE
kernel.CreateIoCompletionPort.restype = wt.HANDLE
kernel.OpenProcess.restype = wt.HANDLE
user.IsWindowVisible.argtypes = [wt.HWND]
user.GetWindowThreadProcessId.argtypes = [wt.HWND, c.POINTER(wt.DWORD)]
user.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user.SendMessageTimeoutW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM,
                                      wt.UINT, wt.UINT, c.POINTER(c.c_size_t)]


def check(result):
    if not result:
        raise c.WinError(c.get_last_error())
    return result


def measure(root):
    job = wt.HANDLE(check(kernel.CreateJobObjectW(None, None)))
    port = wt.HANDLE(check(kernel.CreateIoCompletionPort(wt.HANDLE(-1), None, 0, 1)))
    association = (wt.HANDLE * 2)(1, port)
    check(kernel.SetInformationJobObject(job, 7, c.byref(association), c.sizeof(association)))
    home = root / "profile"
    workspace = root / "workspace"
    workspace.mkdir()
    env = dict(os.environ, DSHR_DESKTOP_HOME=str(home))
    started = time.monotonic()
    process, thread, pid, _ = _winapi.CreateProcess(
        str(exe), subprocess.list2cmdline([str(exe)]), None, None, False,
        4, env, str(workspace), subprocess.STARTUPINFO())
    ready = None
    closing = False
    processes = []
    peak = 0

    @c.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def find_window(hwnd, _):
        nonlocal ready, closing
        target = wt.DWORD()
        user.GetWindowThreadProcessId(hwnd, c.byref(target))
        if target.value == pid and user.IsWindowVisible(hwnd):
            if ready is None and user.SendMessageTimeoutW(hwnd, 0, 0, 0, 2, 100, None):
                ready = time.monotonic()
                print("responsive_ms", round(1000 * (ready - started)))
            elif ready and time.monotonic() - ready >= 4:
                closing = bool(user.PostMessageW(hwnd, 0x10, 0, 0))
        return not closing

    try:
        check(kernel.AssignProcessToJobObject(job, wt.HANDLE(process)))
        if kernel.ResumeThread(wt.HANDLE(thread)) != 1:
            raise RuntimeError("test process did not resume")
        while time.monotonic() - started < 45:
            code, key, identity = wt.DWORD(), c.c_size_t(), wt.HANDLE()
            if kernel.GetQueuedCompletionStatus(port, c.byref(code), c.byref(key),
                                                c.byref(identity), 20):
                if code.value == 6:
                    processes.append(identity.value)
                    image_name = c.create_unicode_buffer(32768)
                    length = wt.DWORD(len(image_name))
                    handle = kernel.OpenProcess(4096, False, identity.value)
                    if handle:
                        kernel.QueryFullProcessImageNameW(wt.HANDLE(handle), 0, image_name, c.byref(length))
                        _winapi.CloseHandle(handle)
                    print("start", identity.value, Path(image_name.value).name)
                elif code.value in (7, 8):
                    print("exit", identity.value)
                elif code.value == 4:
                    break
            elif c.get_last_error() != 258:
                raise c.WinError(c.get_last_error())
            if not closing:
                data = c.create_string_buffer(8 + 8 * c.sizeof(c.c_size_t))
                check(psapi.GetProcessMemoryInfo(wt.HANDLE(process), data, c.sizeof(data)))
                peak = max(peak, c.c_size_t.from_buffer(data, 8).value)
                user.EnumWindows(find_window, 0)
        else:
            raise TimeoutError("test window or a child process did not exit")
        if not closing or _winapi.GetExitCodeProcess(process) != 0 or processes != [pid]:
            raise RuntimeError("blank desktop must open and close with no child processes")
        # PROCESS_MEMORY_COUNTERS has two DWORDs followed by eight SIZE_Ts.
        print("peak_working_set_bytes", peak)
    finally:
        if _winapi.GetExitCodeProcess(process) == 259:
            _winapi.TerminateProcess(process, 1)
            _winapi.WaitForSingleObject(process, 5000)
        for handle in (thread, process, job.value, port.value):
            _winapi.CloseHandle(handle)


with tempfile.TemporaryDirectory(prefix="dshr-blank-") as scratch:
    measure(Path(scratch))
