"""Observe a suspended desktop process from launch to Job drain."""
import _winapi
import concurrent.futures
import msvcrt
import os
import threading
import ctypes as c
from ctypes import wintypes as wt
from pathlib import Path
import subprocess
import time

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


def node_role(handle, external=None):
    # ProcessCommandLineInformation returns a UNICODE_STRING in our buffer.
    # Do not log command lines: the arguments can contain private profile data.
    raw = c.create_string_buffer(131072)
    query = c.WinDLL('ntdll').NtQueryInformationProcess
    if query(wt.HANDLE(handle), 60, raw, len(raw), None) != 0:
        return 'unknown'
    pointer = c.c_void_p.from_buffer(raw, c.sizeof(c.c_void_p)).value
    length = c.c_ushort.from_buffer(raw).value
    if not pointer or not c.addressof(raw) <= pointer <= c.addressof(raw) + len(raw) - length:
        return 'unknown'
    command = c.wstring_at(pointer, length // 2)
    if any(marker in command for marker in ('dsh-desktop-host', 'supervisor', 'react-worker.mjs')):
        return 'forbidden'
    if '--input-type=module' in command and 'dshr-node-executor.mjs' in command:
        return 'node-executor'
    shell = c.WinDLL('shell32', use_last_error=True)
    shell.CommandLineToArgvW.restype = c.POINTER(wt.LPWSTR)
    argc = c.c_int()
    argv = check(shell.CommandLineToArgvW(wt.LPCWSTR(command), c.byref(argc)))
    try:
        args = argv[:argc.value]
    finally:
        kernel.LocalFree(c.cast(argv, wt.HANDLE))
    if external and args == external:
        return 'mcp-stdio'
    if len(args) == 7 and args[1:4] == ['--expose-internals', '--input-type=module', '-e']:
        src = Path(__file__).resolve().parents[2] / 'crates/plugin-host/src'
        entry = '\n'.join((src / name).read_bytes().decode() for name in ('code_highlight.mjs', 'executor-protocol.mjs'))
        if (args[4] == entry and args[5] == '--'
                and Path(args[6]) == Path(args[0]).parent / 'resources/app.asar/dsh'):
            return 'syntax-executor'
        image = '\n'.join((src / name).read_bytes().decode() for name in
                          ('call-frame.mjs', 'attachments.mjs', 'executor-protocol.mjs'))
        if (args[4] == image and args[5] == '--'
                and Path(args[6]) == Path(args[0]).parent / 'resources/app.asar/dsh'):
            return 'attachment-executor'
    # The locked workspace recorder asks the official Windows subprocess
    # runner to locate the Git repository before the first tool dispatch.
    if len(args) == 9:
        executable = Path(args[0])
        runner = executable.parent / 'resources/app.asar/dsh/node_modules/@deepseek-ai/dsh-subprocess-local/lib/runner.js'
        if (executable.name == 'DeepSeek Harness.exe' and Path(args[1]) == runner
                and args[2] == '--' and Path(args[3]).name.lower() == 'git.exe'
                and args[4:] == ['rev-parse', '--show-toplevel', '--absolute-git-dir', '--git-path', 'objects']):
            return 'workspace-git-probe'
    return 'unclassified'


def observe(job, port, started, stop, classify):
    handles = {}
    try:
        return observe_events(job, port, started, stop, classify, handles)
    finally:
        for handle in handles.values():
            _winapi.CloseHandle(handle)


def observe_events(job, port, started, stop, classify, handles):
    events = []
    live = {}
    peak = samples = 0
    drained = False
    while not stop.is_set():
        code, key, identity = wt.DWORD(), c.c_size_t(), wt.HANDLE()
        if kernel.GetQueuedCompletionStatus(port, c.byref(code), c.byref(key),
                                            c.byref(identity), 20):
            pid = identity.value
            ms = round((time.monotonic() - started) * 1000)
            if code.value == 6:
                live[pid] = '?'
                # Retain the process identity for a second check if the Job
                # omits an exit notification for a short-lived child.
                handle = kernel.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
                if handle:
                    handles[pid] = handle
                events.append([ms, 'start', pid, '?'])
            elif code.value in (7, 8):
                del live[pid]
                if pid in handles:
                    _winapi.CloseHandle(handles.pop(pid))
                events.append([ms, 'exit' if code.value == 7 else 'abnormal', pid])
            elif code.value == 4:
                drained = True
        elif c.get_last_error() != 258:
            raise c.WinError(c.get_last_error())
        if drained and (not live or code.value == 0):
            # Job messages can be lost. Check total creations independently and
            # retain unmatched starts instead of inventing individual exit times.
            accounting = c.create_string_buffer(48)
            check(kernel.QueryInformationJobObject(job, 1, accounting, len(accounting), None))
            created, active = (wt.DWORD * 2).from_buffer(accounting, 36)
            if not samples or active or not created:
                raise RuntimeError('invalid job accounting')
            confirmed = [pid for pid in live if pid in handles
                         and _winapi.WaitForSingleObject(handles[pid], 0) == 0]
            return dict(events=events, confirmedAtDrain=confirmed, treePeakSampledBytes=peak, samples=samples,
                        created=created, activeAtDrain=active, missingExits=list(live),
                        missingStarts=created - sum(row[1] == 'start' for row in events))
        # PROCESS_MEMORY_COUNTERS: two DWORDs, PeakWorkingSetSize, WorkingSetSize.
        total = 0
        for pid in live:
            handle = kernel.OpenProcess(4096, False, pid)
            if not handle:
                continue
            try:
                if live[pid] == '?':
                    name = c.create_unicode_buffer(32768)
                    size = wt.DWORD(len(name))
                    if kernel.QueryFullProcessImageNameW(wt.HANDLE(handle), 0, name, c.byref(size)):
                        live[pid] = Path(name.value).name
                        row = next(row for row in reversed(events) if row[2] == pid)
                        row[3] = live[pid]
                        if classify and live[pid] in ('DeepSeek Harness.exe', 'node.exe'):
                            row.append(node_role(handle, classify if isinstance(classify, list) else None))
                offset = 8 + c.sizeof(c.c_size_t)
                counters = c.create_string_buffer(8 + 8 * c.sizeof(c.c_size_t))
                if psapi.GetProcessMemoryInfo(wt.HANDLE(handle), counters, c.sizeof(counters)):
                    total += c.c_size_t.from_buffer(counters, offset).value
            finally:
                _winapi.CloseHandle(handle)
        peak = max(peak, total)
        samples += int(total > 0)
    raise RuntimeError('job did not drain')


def measure(args, env, workspace, interact, *, classify=False, pass_job=False, start_barrier=None, crash_owner=False, stderr_path=None):
    job = wt.HANDLE(check(kernel.CreateJobObjectW(None, None)))
    port = wt.HANDLE(check(kernel.CreateIoCompletionPort(wt.HANDLE(-1), None, 0, 1)))
    association = (wt.HANDLE * 2)(1, port)
    check(kernel.SetInformationJobObject(job, 7, c.byref(association), c.sizeof(association)))
    handles = [job.value, port.value]
    result = None
    stop = threading.Event()
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        try:
            started = time.monotonic()
            si = subprocess.STARTUPINFO()
            inherit = False
            stderr_fd = None
            if stderr_path is not None:
                Path(stderr_path).parent.mkdir(parents=True, exist_ok=True)
                stderr_fd = os.open(
                    str(stderr_path),
                    os.O_WRONLY | os.O_CREAT | os.O_APPEND | getattr(os, 'O_BINARY', 0),
                    0o600,
                )
                log_handle = msvcrt.get_osfhandle(stderr_fd)
                check(kernel.SetHandleInformation(wt.HANDLE(log_handle), 1, 1))
                si.dwFlags |= _winapi.STARTF_USESTDHANDLES
                si.hStdOutput = log_handle
                si.hStdError = log_handle
                si.hStdInput = _winapi.GetStdHandle(_winapi.STD_INPUT_HANDLE)
                inherit = True
            try:
                process, thread, pid, _ = _winapi.CreateProcess(
                    str(args[0]), subprocess.list2cmdline(args), None, None, inherit,
                    4, env, str(workspace), si)
            finally:
                if stderr_fd is not None:
                    os.close(stderr_fd)
            handles.extend([process, thread])
            if not kernel.AssignProcessToJobObject(job, wt.HANDLE(process)):
                error = c.WinError(c.get_last_error())
                _winapi.TerminateProcess(process, 1)
                raise error
            result = pool.submit(observe, job, port, started, stop, classify)
            if start_barrier is not None:
                start_barrier.wait(timeout=10)
            if kernel.ResumeThread(wt.HANDLE(thread)) != 1:
                raise RuntimeError('test process did not resume')
            if crash_owner:
                ready = interact(pid, started, process)
            else:
                ready = interact(pid, started, job) if pass_job else interact(pid, started)
            expected_exit = 0
            if crash_owner and ready == 'owner':
                expected_exit = 71
                _winapi.TerminateProcess(process, expected_exit)
            report = result.result(timeout=20)
            if _winapi.GetExitCodeProcess(process) != expected_exit or report['events'][0][2] != pid:
                raise RuntimeError('unexpected exit or root process')
            if crash_owner:
                report['exitCode'] = expected_exit
            return dict(report, observation=ready)
        finally:
            kernel.TerminateJobObject(job, 1)
            if result is not None:
                concurrent.futures.wait([result], timeout=5)
            stop.set()
            if len(handles) == 4:
                _winapi.WaitForSingleObject(process, 5000)
            pool.shutdown()
            for handle in handles:
                _winapi.CloseHandle(handle)
