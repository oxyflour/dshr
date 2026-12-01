import ctypes as c
from ctypes import wintypes as w
import json
from math import ceil
from pathlib import Path
import sys
import tempfile
from time import perf_counter_ns, sleep

GENERIC_WRITE = 0x40000000
FILE_SHARE_READ = 1
CREATE_NEW = 1
FILE_ATTRIBUTE_NORMAL = 0x80
FILE_FLAG_WRITE_THROUGH = 0x80000000
FILE_ALLOCATION_INFO_CLASS = 5
FLUSH_FLAGS_FILE_DATA_SYNC_ONLY = 4
RESERVED_BYTES = 1024 * 1024
WARMUPS = 2
TRIALS = 21

kernel = c.WinDLL("kernel32", use_last_error=True)
ntdll = c.WinDLL("ntdll")
create = kernel.CreateFileW
create.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID, w.DWORD, w.DWORD, w.HANDLE]
create.restype = w.HANDLE
write = kernel.WriteFile
write.argtypes = [w.HANDLE, w.LPCVOID, w.DWORD, c.POINTER(w.DWORD), w.LPVOID]
write.restype = w.BOOL
flush = kernel.FlushFileBuffers
flush.argtypes = [w.HANDLE]
flush.restype = w.BOOL
close = kernel.CloseHandle
close.argtypes = [w.HANDLE]
close.restype = w.BOOL
file_information = kernel.SetFileInformationByHandle
file_information.argtypes = [w.HANDLE, c.c_int, w.LPVOID, w.DWORD]
file_information.restype = w.BOOL
volume_information = kernel.GetVolumeInformationByHandleW
volume_information.argtypes = [w.HANDLE, w.LPWSTR, w.DWORD, w.LPDWORD, w.LPDWORD, w.LPDWORD, w.LPWSTR, w.DWORD]
volume_information.restype = w.BOOL


class IoStatusBlock(c.Structure):
    _fields_ = [("status", c.c_void_p), ("information", c.c_size_t)]


flush_data = ntdll.NtFlushBuffersFileEx
flush_data.argtypes = [w.HANDLE, w.DWORD, w.LPVOID, w.DWORD, c.POINTER(IoStatusBlock)]
flush_data.restype = w.LONG

target = Path(sys.argv[1]).absolute()
payloads = [((bytes([i]) * (200 + i * 19))) for i in range(32)]
expected = b"".join(payloads)
invalid = w.HANDLE(-1).value


def probe(path, operation):
    through = operation == "bufferedWriteThrough"
    flags = FILE_ATTRIBUTE_NORMAL | (FILE_FLAG_WRITE_THROUGH if through else 0)
    handle = create(str(path), GENERIC_WRITE, FILE_SHARE_READ, None, CREATE_NEW, flags, None)
    if handle == invalid:
        raise c.WinError(c.get_last_error())
    try:
        file_system = c.create_unicode_buffer(64)
        if not volume_information(handle, None, 0, None, None, None, file_system, len(file_system)):
            raise c.WinError(c.get_last_error())
        if operation == "preallocatedAndSync":
            # FileAllocationInfo reserves clusters without changing the readable EOF.
            allocation = c.c_int64(RESERVED_BYTES)
            if not file_information(handle, FILE_ALLOCATION_INFO_CLASS, c.byref(allocation), c.sizeof(allocation)):
                raise c.WinError(c.get_last_error())
            assert path.stat().st_size == 0
        if not flush(handle):
            raise c.WinError(c.get_last_error())
        count = w.DWORD()
        ios = IoStatusBlock()
        started = perf_counter_ns()
        for payload in payloads:
            if not write(handle, payload, len(payload), c.byref(count), None):
                raise c.WinError(c.get_last_error())
            assert count.value == len(payload)
            if operation == "dataAndStorageSync":
                status = flush_data(handle, FLUSH_FLAGS_FILE_DATA_SYNC_ONLY, None, 0, c.byref(ios))
                assert status == 0, hex(status & 0xffffffff)
            elif not through and not flush(handle):
                raise c.WinError(c.get_last_error())
        elapsed = (perf_counter_ns() - started) / 1e6
    finally:
        assert close(handle)
    assert path.read_bytes() == expected
    return file_system.value, elapsed


def summary(values):
    ordered = sorted(values)
    return {"p50": ordered[ceil(len(ordered) * 0.50) - 1], "p95": ordered[ceil(len(ordered) * 0.95) - 1]}


samples = []
file_systems = set()
variants = ["bufferedAndSync", "bufferedWriteThrough", "dataAndStorageSync", "preallocatedAndSync"]
with tempfile.TemporaryDirectory(prefix="dshr-write-durability-", dir=target.parent) as folder:
    for number in range(WARMUPS + TRIALS):
        pair = {}
        shift = number % len(variants)
        for key in variants[shift:] + variants[:shift]:
            path = Path(folder, f"{number}-{key}.tmp")
            file_system, pair[key] = probe(path, key)
            file_systems.add(file_system)
            sleep(0.05)
        if number >= WARMUPS:
            samples.append(pair)

target.write_text(json.dumps({"fileSystems": sorted(file_systems), "writesPerTrial": len(payloads), "payloadBytes": len(expected),
    "warmups": WARMUPS, "samples": samples,
    "summary": {key: summary([pair[key] for pair in samples]) for key in samples[0]}}, indent=2) + "\n")
