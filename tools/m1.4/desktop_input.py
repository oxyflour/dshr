"""Capture and interact with the GPUI test window without global input."""
import ctypes as c
from ctypes import wintypes as wt

from PIL import Image
from desktop_job import user as u, check

g = c.WinDLL('gdi32', use_last_error=True)
u.SetProcessDPIAware()
for f in [g.CreateCompatibleBitmap, g.CreateCompatibleDC, g.SelectObject, u.GetWindowDC]:
    f.restype = wt.HANDLE


def capture(h):
    h = wt.HWND(h)
    r = wt.RECT()
    u.GetWindowRect(h, c.byref(r))
    w, b = r.right-r.left, r.bottom-r.top
    dc = wt.HDC(u.GetWindowDC(h))
    mem = wt.HDC(g.CreateCompatibleDC(dc))
    bm = wt.HANDLE(g.CreateCompatibleBitmap(dc, w, b))
    old = wt.HANDLE(g.SelectObject(mem, bm))
    try:
        check(u.PrintWindow(h, mem, 2))
        data = c.create_string_buffer(4*w*b)
        check(g.GetBitmapBits(bm, len(data), data))
        return Image.frombytes('RGB', (w, b), data.raw, 'raw', 'BGRX')
    finally:
        g.SelectObject(mem, old)
        g.DeleteObject(bm)
        g.DeleteDC(mem)
        u.ReleaseDC(h, dc)


def window(pid):
    found = []

    @c.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def visit(h, _):
        target = wt.DWORD()
        u.GetWindowThreadProcessId(wt.HWND(h), c.byref(target))
        if target.value == pid and u.IsWindowVisible(wt.HWND(h)):
            found.append(h)
        return True

    u.EnumWindows(visit, 0)
    return found[0] if found else None


def mouse_position(hwnd, x, y):
    pt, rect = wt.POINT(), wt.RECT()
    check(u.ClientToScreen(hwnd, c.byref(pt)))
    check(u.GetWindowRect(hwnd, c.byref(rect)))
    return (rect.top + y - pt.y) * 65536 + rect.left + x - pt.x


def move_pointer(hwnd, x, y):
    check(u.PostMessageW(hwnd, 512, 0, mouse_position(hwnd, x, y)))


def click(hwnd, x, y):
    pos = mouse_position(hwnd, x, y)
    for msg in [512, 513, 514]:
        check(u.PostMessageW(hwnd, msg, int(msg == 513), pos))
