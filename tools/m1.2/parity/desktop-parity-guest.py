"""Run only in the disposable guest. No input is sent to the host desktop.

Pure Bounding Box (BBox) parity driver: no screenshots or pixel comparisons.
"""
import ctypes as c
from ctypes import wintypes as wt
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import time
import traceback
import zlib


def _write_png(path, width, height, bgra):
    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data) & 0xffffffff)
    stride = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        row = bgra[y * stride:(y + 1) * stride]
        rgb = bytearray(width * 3)
        rgb[0::3] = row[2::4]
        rgb[1::3] = row[1::4]
        rgb[2::3] = row[0::4]
        raw.extend(rgb)
    ihdr = struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0)
    png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', ihdr) + chunk(b'IDAT', zlib.compress(bytes(raw), 6)) + chunk(b'IEND', b'')
    Path(path).write_bytes(png)


def _save_window_png(user32, hwnd, path):
    gdi = c.WinDLL('gdi32', use_last_error=True)
    rect = wt.RECT()
    if not user32.GetWindowRect(hwnd, c.byref(rect)):
        return False
    w = rect.right - rect.left
    h = rect.bottom - rect.top
    if w <= 0 or h <= 0:
        return False
    sdc = user32.GetWindowDC(hwnd)
    if not sdc:
        return False
    mdc = gdi.CreateCompatibleDC(sdc)
    bmp = gdi.CreateCompatibleBitmap(sdc, w, h)
    old = gdi.SelectObject(mdc, bmp)
    try:
        ok = user32.PrintWindow(hwnd, mdc, 2)
        if not ok:
            gdi.BitBlt(mdc, 0, 0, w, h, sdc, 0, 0, 0x00CC0020)
        class BITMAPINFOHEADER(c.Structure):
            _fields_ = [
                ('biSize', wt.DWORD), ('biWidth', wt.LONG), ('biHeight', wt.LONG),
                ('biPlanes', wt.WORD), ('biBitCount', wt.WORD), ('biCompression', wt.DWORD),
                ('biSizeImage', wt.DWORD), ('biXPelsPerMeter', wt.LONG), ('biYPelsPerMeter', wt.LONG),
                ('biClrUsed', wt.DWORD), ('biClrImportant', wt.DWORD),
            ]
        bmi = BITMAPINFOHEADER()
        bmi.biSize = c.sizeof(bmi)
        bmi.biWidth = w
        bmi.biHeight = -h
        bmi.biPlanes = 1
        bmi.biBitCount = 32
        bmi.biCompression = 0
        buf = (c.c_ubyte * (w * h * 4))()
        gdi.GetDIBits(mdc, bmp, 0, h, buf, c.byref(bmi), 0)
        _write_png(path, w, h, memoryview(buf).tobytes())
        return True
    finally:
        gdi.SelectObject(mdc, old)
        gdi.DeleteObject(bmp)
        gdi.DeleteDC(mdc)
        user32.ReleaseDC(hwnd, sdc)


def _scale_of(bounds_snap):
    if bounds_snap:
        scale = (bounds_snap.get('viewport') or {}).get('scale')
        if scale:
            return float(scale)
    return 1.25


def _box_of(bounds_snap, key):
    if not bounds_snap:
        return None
    return next(
        (b for b in bounds_snap.get('boxes', []) if b.get('visible', True) and b.get('key') == key),
        None,
    )


def _find_box(bounds_snap, predicate):
    if not bounds_snap:
        return None
    return next(
        (b for b in bounds_snap.get('boxes', []) if b.get('visible', True) and predicate(b)),
        None,
    )


def _box_rect(bounds_snap, key):
    box = _box_of(bounds_snap, key)
    return box.get('rect') if box else None


def _box_label(bounds_snap, key):
    box = _box_of(bounds_snap, key)
    return (box.get('label') or '').strip() if box else ''


def _has_box(bounds_snap, key, min_width=1.0, min_height=1.0):
    rect = _box_rect(bounds_snap, key)
    return bool(rect and rect.get('width', 0) >= min_width and rect.get('height', 0) >= min_height)


def _find_window(u, pid):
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


def native_checks(bounds_map):
    b04 = bounds_map.get('04')
    b01 = bounds_map.get('01')
    b02 = bounds_map.get('02')
    b07 = bounds_map.get('07')
    b_down = bounds_map.get('down')
    b_clear = bounds_map.get('clear')
    b08 = bounds_map.get('08')
    b_changed = bounds_map.get('changed')
    b_reopen = bounds_map.get('reopen')
    b09 = bounds_map.get('09')
    b10 = bounds_map.get('10')
    b11 = bounds_map.get('11')
    b12 = bounds_map.get('12')
    b13 = bounds_map.get('13')
    b14 = bounds_map.get('14')
    b14_closed = bounds_map.get('14_closed')

    def has_slash_menu(snap):
        return _has_box(snap, 'popup:slash.menu') or _has_box(snap, 'popup:menu')

    def is_readonly(snap):
        return '仅可查看' in _box_label(snap, 'control:permission.trigger')

    def composer_card_width_ok(snap, sidebar_collapsed):
        card = _box_rect(snap, 'region:composer.card')
        vp_w = float(((snap or {}).get('viewport') or {}).get('width') or 0.0)
        if not card or vp_w <= 0.0:
            return True
        sidebar_w = 0.0 if sidebar_collapsed else float((_box_rect(snap, 'region:sidebar') or {}).get('width') or 0.0)
        col_w = vp_w - sidebar_w
        expected = min(880.0, max(680.0, col_w * 0.64)) + 32.0
        return abs(float(card.get('width', 0.0)) - expected) <= 6.0

    def composer_card_expands_on_collapse():
        c01 = _box_rect(b01, 'region:composer.card')
        c11 = _box_rect(b11, 'region:composer.card')
        vp_w = float(((b11 or {}).get('viewport') or {}).get('width') or 0.0)
        if c01 and c11 and vp_w >= 1150.0:
            return float(c11.get('width', 0.0)) > float(c01.get('width', 0.0)) + 20.0
        return True

    def has_settings_dialog(snap):
        if not _has_box(snap, 'dialog:settings', min_width=200.0, min_height=200.0):
            return False
        dlg = _box_rect(snap, 'dialog:settings')
        vp_h = float(((snap or {}).get('viewport') or {}).get('height') or 0.0)
        if dlg and vp_h > 0.0:
            expected_y = (vp_h - float(dlg.get('height', 0.0))) / 2.0
            if abs(float(dlg.get('y', 0.0)) - expected_y) > 6.0:
                return False
        return bool(_find_box(snap, lambda b: b.get('zLayer') == 'dialog' and any(
            word in (b.get('label') or '') for word in ('通用', '模型')
        )))

    return {
        '04': bool(
            _has_box(b04, 'region:transcript', min_width=100.0, min_height=40.0)
            and _has_box(b04, 'region:composer', min_width=100.0, min_height=40.0)
            and _has_box(b04, 'region:sidebar', min_width=100.0, min_height=100.0)
        ),
        '01': bool(
            _has_box(b01, 'region:main', min_width=100.0, min_height=100.0)
            and not _has_box(b01, 'region:transcript', min_width=10.0, min_height=10.0)
            and _has_box(b01, 'control:composer.editor', min_width=100.0, min_height=20.0)
            and _has_box(b01, 'control:composer.send', min_width=20.0, min_height=20.0)
            and composer_card_width_ok(b01, False)
        ),
        '02': bool(
            _has_box(b02, 'control:composer.editor', min_width=100.0, min_height=20.0)
            and _has_box(b02, 'control:composer.send', min_width=20.0, min_height=20.0)
            and _has_box(b02, 'region:composer', min_width=100.0, min_height=40.0)
        ),
        '07': bool(
            has_slash_menu(b07)
            and has_slash_menu(b_down)
            and not has_slash_menu(b_clear)
        ),
        '08': bool(
            _has_box(b08, 'popup:permission.menu', min_width=60.0, min_height=40.0)
            and not is_readonly(b08)
            and not _has_box(b_changed, 'popup:permission.menu')
            and is_readonly(b_changed)
            and _has_box(b_reopen, 'popup:permission.menu', min_width=60.0, min_height=40.0)
            and is_readonly(b_reopen)
        ),
        '09': has_settings_dialog(b09),
        '10': bool(
            _has_box(b10, 'region:sidebar.right', min_width=100.0, min_height=100.0)
            and _has_box(b10, 'region:main', min_width=100.0, min_height=100.0)
        ),
        '11': bool(
            not _has_box(b11, 'region:sidebar', min_width=10.0, min_height=10.0)
            and _box_label(b11, 'slot:left-sidebar-toggle') == '打开侧边栏'
            and composer_card_width_ok(b11, True)
            and composer_card_expands_on_collapse()
        ),
        '12': bool(
            _has_box(b12, 'region:sidebar.files', min_width=150.0, min_height=100.0)
            and _find_box(b12, lambda b: 'README.md' in (b.get('label') or ''))
            and _find_box(b12, lambda b: 'guide.txt' in (b.get('label') or ''))
            and not _find_box(b12, lambda b: '读取失败' in (b.get('label') or ''))
        ),
        '13': bool(
            _has_box(b13, 'region:sidebar.terminal', min_width=200.0, min_height=100.0)
            and not _find_box(b13, lambda b: '没有可用的 Shell' in (b.get('label') or '') or '终端连接' in (b.get('label') or ''))
        ),
        '14': bool(
            _has_box(b14, 'region:session.panel', min_width=180.0, min_height=60.0)
            and (b14_closed is not None and not _has_box(b14_closed, 'region:session.panel', min_width=20.0, min_height=20.0))
        ),
    }


def _query_monitor_dpi(u):
    class _POINT(c.Structure):
        _fields_ = [('x', c.c_long), ('y', c.c_long)]

    try:
        shcore = c.WinDLL('shcore')
        hmon = u.MonitorFromPoint(_POINT(0, 0), 1)
        dx, dy = c.c_uint32(), c.c_uint32()
        if hmon and shcore.GetDpiForMonitor(c.c_void_p(hmon), 0, c.byref(dx), c.byref(dy)) == 0 and dx.value:
            return int(dx.value)
    except Exception:
        pass
    try:
        return int(u.GetDpiForSystem())
    except Exception:
        return 96


def _work_area(u):
    class _RECT(c.Structure):
        _fields_ = [('left', c.c_long), ('top', c.c_long), ('right', c.c_long), ('bottom', c.c_long)]

    wa = _RECT()
    if u.SystemParametersInfoW(0x0030, 0, c.byref(wa), 0):
        return (int(wa.left), int(wa.top), int(wa.right), int(wa.bottom))
    return (0, 0, int(u.GetSystemMetrics(0)), int(u.GetSystemMetrics(1)) - 48)


def configure_wide_display(u):
    try:
        u.SetProcessDpiAwarenessContext(c.c_void_p(-4))
    except Exception:
        pass
    info = {
        'initialScreen': [int(u.GetSystemMetrics(0)), int(u.GetSystemMetrics(1))],
        'initialDpi': _query_monitor_dpi(u),
    }

    class _LUID(c.Structure):
        _fields_ = [('LowPart', c.c_uint32), ('HighPart', c.c_int32)]

    class _SRC(c.Structure):
        _fields_ = [
            ('adapterId', _LUID),
            ('id', c.c_uint32),
            ('modeInfoIdx', c.c_uint32),
            ('statusFlags', c.c_uint32),
        ]

    class _PATH(c.Structure):
        _fields_ = [('sourceInfo', _SRC), ('targetInfo', c.c_byte * 48), ('flags', c.c_uint32)]

    class _HDR(c.Structure):
        _fields_ = [
            ('type', c.c_int32),
            ('size', c.c_uint32),
            ('adapterId', _LUID),
            ('id', c.c_uint32),
        ]

    class _DPI_GET(c.Structure):
        _fields_ = [
            ('header', _HDR),
            ('minScaleRel', c.c_int32),
            ('curScaleRel', c.c_int32),
            ('maxScaleRel', c.c_int32),
        ]

    class _DPI_SET(c.Structure):
        _fields_ = [('header', _HDR), ('scaleRel', c.c_int32)]

    try:
        np, nm = c.c_uint32(), c.c_uint32()
        if u.GetDisplayConfigBufferSizes(2, c.byref(np), c.byref(nm)) == 0 and np.value > 0:
            paths = (_PATH * np.value)()
            modes = (c.c_byte * 64 * nm.value)()
            if u.QueryDisplayConfig(2, c.byref(np), paths, c.byref(nm), modes, None) == 0:
                src = paths[0].sourceInfo
                get_dpi = _DPI_GET()
                get_dpi.header.type = -3
                get_dpi.header.size = c.sizeof(_DPI_GET)
                get_dpi.header.adapterId = src.adapterId
                get_dpi.header.id = src.id
                rc_get = u.DisplayConfigGetDeviceInfo(c.byref(get_dpi))
                info['displayConfigGet'] = {
                    'rc': int(rc_get),
                    'minScaleRel': int(get_dpi.minScaleRel),
                    'curScaleRel': int(get_dpi.curScaleRel),
                    'maxScaleRel': int(get_dpi.maxScaleRel),
                }
                if rc_get == 0:
                    phys_w = info['initialScreen'][0]
                    want_rel = (
                        get_dpi.minScaleRel + 1
                        if phys_w / 1.25 >= 1120 and get_dpi.minScaleRel + 1 <= get_dpi.maxScaleRel
                        else get_dpi.minScaleRel
                    )
                    if want_rel != get_dpi.curScaleRel:
                        set_dpi = _DPI_SET()
                        set_dpi.header.type = -4
                        set_dpi.header.size = c.sizeof(_DPI_SET)
                        set_dpi.header.adapterId = src.adapterId
                        set_dpi.header.id = src.id
                        set_dpi.scaleRel = want_rel
                        rc_set = u.DisplayConfigSetDeviceInfo(c.byref(set_dpi))
                        info['displayConfigSet'] = {'targetRel': int(want_rel), 'rc': int(rc_set)}
                        if rc_set == 0:
                            time.sleep(0.4)
    except Exception as exc:
        info['displayConfigError'] = repr(exc)

    screen_w = int(u.GetSystemMetrics(0))
    dpi = _query_monitor_dpi(u)
    logical_w = screen_w * 96.0 / max(96, dpi)

    class _DEVMODEW(c.Structure):
        _fields_ = [
            ('dmDeviceName', c.c_wchar * 32), ('dmSpecVersion', c.c_uint16), ('dmDriverVersion', c.c_uint16),
            ('dmSize', c.c_uint16), ('dmDriverExtra', c.c_uint16), ('dmFields', c.c_uint32),
            ('dmPositionX', c.c_int32), ('dmPositionY', c.c_int32),
            ('dmDisplayOrientation', c.c_uint32), ('dmDisplayFixedOutput', c.c_uint32),
            ('dmColor', c.c_int16), ('dmDuplex', c.c_int16), ('dmYResolution', c.c_int16),
            ('dmTTOption', c.c_int16), ('dmCollate', c.c_int16), ('dmFormName', c.c_wchar * 32),
            ('dmLogPixels', c.c_uint16), ('dmBitsPerPel', c.c_uint32),
            ('dmPelsWidth', c.c_uint32), ('dmPelsHeight', c.c_uint32),
            ('dmDisplayFlags', c.c_uint32), ('dmDisplayFrequency', c.c_uint32),
            ('dmICMMethod', c.c_uint32), ('dmICMIntent', c.c_uint32), ('dmMediaType', c.c_uint32),
            ('dmDitherType', c.c_uint32), ('dmReserved1', c.c_uint32), ('dmReserved2', c.c_uint32),
            ('dmPanningWidth', c.c_uint32), ('dmPanningHeight', c.c_uint32),
        ]

    try:
        modes = []
        idx = 0
        while True:
            dm = _DEVMODEW()
            dm.dmSize = c.sizeof(_DEVMODEW)
            if not u.EnumDisplaySettingsW(None, idx, c.byref(dm)):
                break
            idx += 1
            if dm.dmBitsPerPel >= 32:
                modes.append((int(dm.dmPelsWidth), int(dm.dmPelsHeight), int(dm.dmDisplayFrequency), dm))
        unique_modes = sorted({(w, h) for w, h, _, _ in modes}, key=lambda item: (item[0] * item[1], item[0]), reverse=True)
        info['availableModes'] = [list(m) for m in unique_modes[:8]]
        if logical_w < 1200:
            min_phys_w = round(1200 * dpi / 96.0)
            candidates = [(w, h, -freq, dm) for w, h, freq, dm in modes if w >= min_phys_w and h >= 720]
            if not candidates and modes:
                best_w, best_h = unique_modes[0]
                if best_w > screen_w:
                    candidates = [(w, h, -freq, dm) for w, h, freq, dm in modes if w == best_w and h == best_h]
            if candidates:
                candidates.sort(key=lambda item: (item[0] * item[1], item[0], item[2]), reverse=True)
                best = candidates[0][3]
                best.dmFields = 0x180000
                rc_cds = u.ChangeDisplaySettingsW(c.byref(best), 0)
                info['changeDisplaySettings'] = {
                    'width': int(best.dmPelsWidth),
                    'height': int(best.dmPelsHeight),
                    'rc': int(rc_cds),
                }
                if rc_cds == 0:
                    time.sleep(0.4)
    except Exception as exc:
        info['changeDisplaySettingsError'] = repr(exc)

    screen = [int(u.GetSystemMetrics(0)), int(u.GetSystemMetrics(1))]
    dpi = _query_monitor_dpi(u)
    wa = _work_area(u)
    info['screen'] = screen
    info['dpi'] = dpi
    info['workArea'] = list(wa)
    info['logicalScreen'] = [round(screen[0] * 96.0 / dpi, 1), round(screen[1] * 96.0 / dpi, 1)]
    return info


def main():
    from desktop_job import measure, user as u, check, kernel

    root = Path('C:/Run')
    out = Path('C:/Result')
    assert Path.cwd() == root and Path('C:/Input/start.cmd').exists()
    official = Path('C:/DSH/DeepSeek Harness.exe')
    fixture = root / 'tools/m1.4/desktop-startup-fixture.mjs'
    env_node = dict(os.environ, ELECTRON_RUN_AS_NODE='1')
    data = root / 'data'
    profile = root / 'profile'
    no_window = getattr(subprocess, 'CREATE_NO_WINDOW', 0)
    display_info = configure_wide_display(u)
    (out / 'display-ready.txt').write_text(json.dumps({
        'initialScreen': display_info['initialScreen'],
        'initialDpi': display_info['initialDpi'],
    }), 'utf8')
    initial_screen = display_info['initialScreen']
    deadline = time.monotonic() + 15.0
    resized_seen_at = None
    last_dims = None
    while time.monotonic() < deadline:
        cur_w, cur_h = int(u.GetSystemMetrics(0)), int(u.GetSystemMetrics(1))
        cur_dpi = _query_monitor_dpi(u)
        cur_logical_w = cur_w * 96.0 / max(96, cur_dpi)
        host_resized = (out / 'host-resized.txt').is_file()
        grew = cur_w > initial_screen[0] or cur_h > initial_screen[1] or cur_logical_w >= 1200
        if host_resized and resized_seen_at is None:
            resized_seen_at = time.monotonic()
        if grew:
            if last_dims == (cur_w, cur_h) and (host_resized or cur_logical_w >= 1200):
                wa = _work_area(u)
                display_info['screen'] = [cur_w, cur_h]
                display_info['dpi'] = cur_dpi
                display_info['workArea'] = list(wa)
                display_info['logicalScreen'] = [
                    round(cur_logical_w, 1),
                    round(cur_h * 96.0 / max(96, cur_dpi), 1),
                ]
                display_info['hostResized'] = host_resized
                display_info['waitedForWideResize'] = True
                break
            last_dims = (cur_w, cur_h)
        elif resized_seen_at is not None and time.monotonic() - resized_seen_at >= 2.5:
            wa = _work_area(u)
            display_info['screen'] = [cur_w, cur_h]
            display_info['dpi'] = cur_dpi
            display_info['workArea'] = list(wa)
            display_info['logicalScreen'] = [
                round(cur_logical_w, 1),
                round(cur_h * 96.0 / max(96, cur_dpi), 1),
            ]
            display_info['hostResized'] = True
            break
        time.sleep(0.3)
    host_display = out / 'host-display.json'
    if host_display.is_file():
        try:
            display_info['hostWindow'] = json.loads(host_display.read_text('utf8-sig'))
        except Exception:
            pass
    screen = display_info['screen']
    dpi = display_info['dpi']
    work_box = tuple(display_info['workArea'])
    work_w = work_box[2] - work_box[0]
    work_h = work_box[3] - work_box[1]
    rest_pos = (work_box[2] - 30, work_box[3] - 40)
    scale_est = dpi / 96.0
    report = {'display': display_info, 'screen': screen, 'dpi': dpi}
    for path in [official.parent / 'resources/app.asar', root / 'dshr.exe']:
        with path.open('rb') as f:
            report[path.name] = hashlib.file_digest(f, 'sha256').hexdigest()
    shader_dir = Path((root / 'shader-path.txt').read_text('utf-8-sig').strip())
    shader_dir.mkdir(parents=True, exist_ok=True)
    for shader in root.glob('*.hlsl'):
        shutil.copy(shader, shader_dir)
    if screen[0] < 1280 or screen[1] < 720:
        raise RuntimeError(f"Unsupported Sandbox display size: {report}")
    report['fixture'] = json.loads(subprocess.check_output(
        [official, fixture, official.parent / 'resources', data, '3'],
        env=env_node, timeout=60, creationflags=no_window))
    print(report)
    workspace = data / 'history workspace'
    (workspace / 'docs').mkdir(parents=True, exist_ok=True)
    (workspace / 'README.md').write_text('# History Workspace\nSample parity file.\n', 'utf8')
    (workspace / 'docs' / 'guide.txt').write_text('nested guide\n', 'utf8')

    def click(x, y):
        check(u.SetCursorPos(int(x), int(y)))
        time.sleep(.12)
        u.mouse_event(2, 0, 0, 0, 0)
        u.mouse_event(4, 0, 0, 0, 0)
        time.sleep(.25)
        u.SetCursorPos(*rest_pos)

    def key(code):
        u.keybd_event(code, 0, 0, 0)
        u.keybd_event(code, 0, 2, 0)
        time.sleep(.08)

    def run(engine):
        home = data / engine
        native = engine == 'native'
        env = dict(os.environ, DSH_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'),
                   DSHR_DESKTOP_HOME=str(home), DSHR_DESKTOP_DSH=str(official))
        bbox_trigger = root / 'bbox-trigger.txt'
        bbox_config = root / 'bbox-probe.json'
        if native:
            if bbox_trigger.exists():
                bbox_trigger.unlink()
            bbox_config.write_text(json.dumps({
                'bbox': {
                    'triggerPath': str(bbox_trigger),
                    'outputDir': str(out),
                }
            }), 'utf8')
            env['DSHR_RENDER_PROBE_CONFIG'] = str(bbox_config)
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            port = str(listener.getsockname()[1])
        args = [root / 'dshr.exe'] if native else [
            official, f'--user-data-dir={profile}', '--disable-background-networking', '--proxy-server=http://127.0.0.1:9',
            f'--inspect=127.0.0.1:{port}', '--remote-debugging-port=0']
        times = {}
        bounds_map = {}

        def box_center(snap_bounds, predicate, fallback=None):
            if not snap_bounds:
                return fallback
            scale = _scale_of(snap_bounds)
            for box in snap_bounds.get('boxes', []):
                if box.get('visible', True) and predicate(box):
                    rect = box.get('rect')
                    if rect:
                        return (
                            round((rect['x'] + rect['width'] / 2) * scale),
                            round((rect['y'] + rect['height'] / 2) * scale),
                        )
            return fallback

        def center_of(case_name, predicate, fallback=None):
            return box_center(bounds_map.get(case_name), predicate, fallback)

        def native_center(case_name, box_key, fallback=None):
            return center_of(case_name, lambda b: b.get('key') == box_key, fallback)

        def interact(pid, started):
            print(engine, pid)
            probe = [root / 'node.exe', Path(__file__).with_name('desktop-parity-ready.mjs'), profile]
            if not native:
                subprocess.run(probe, timeout=95, check=True, creationflags=no_window)

            def state():
                return json.loads(subprocess.check_output([*probe, 'state'], timeout=10, creationflags=no_window))

            while not (h := _find_window(u, pid)):
                handle = kernel.OpenProcess(0x1000, False, pid)
                if not handle:
                    raise RuntimeError('application exited before showing a window')
                status = c.c_ulong()
                kernel.GetExitCodeProcess(c.c_void_p(handle), c.byref(status))
                kernel.CloseHandle(c.c_void_p(handle))
                if status.value != 259:
                    raise RuntimeError(hex(status.value))
                if time.monotonic() - started > 40:
                    raise TimeoutError('no window')
                time.sleep(.2)
            u.ShowWindow(h, 3)
            u.SetForegroundWindow(h)
            u.SetCursorPos(*rest_pos)

            def ensure_focus():
                fg = u.GetForegroundWindow()
                if fg != h:
                    if u.IsWindow(h):
                        u.SetForegroundWindow(h)
                        time.sleep(.15)
                        fg = u.GetForegroundWindow()
                    if fg != h:
                        handle = kernel.OpenProcess(0x1000, False, pid)
                        if handle:
                            status = c.c_ulong()
                            try:
                                kernel.GetExitCodeProcess(c.c_void_p(handle), c.byref(status))
                            finally:
                                kernel.CloseHandle(c.c_void_p(handle))
                            if status.value != 259:
                                tail = ''
                                err_log = out / 'native-stderr.log'
                                if err_log.is_file():
                                    tail = err_log.read_text('utf8', errors='replace')[-1500:]
                                raise RuntimeError(
                                    f'application exited unexpectedly (exit={hex(status.value)}, is_window={bool(u.IsWindow(h))}): {tail}'
                                )
                        title = c.create_unicode_buffer(256)
                        cls = c.create_unicode_buffer(256)
                        if fg:
                            u.GetWindowTextW(fg, title, 256)
                            u.GetClassNameW(fg, cls, 256)
                        raise RuntimeError(f'test window lost focus to {cls.value!r} {title.value!r}')

            def capture_native_bounds(name, timeout=2.5):
                target_bounds = out / f'native-{name}-bounds.json'
                if target_bounds.exists():
                    target_bounds.unlink()
                bbox_trigger.write_text(name, 'utf8')
                wait_until = time.monotonic() + timeout
                while time.monotonic() < wait_until:
                    if target_bounds.is_file():
                        return json.loads(target_bounds.read_text('utf8'))
                    time.sleep(0.05)
                if bbox_trigger.exists():
                    try:
                        bbox_trigger.unlink()
                    except OSError:
                        pass
                raise TimeoutError(f'native bbox capture timed out for {name}')

            def poll_native_bounds(predicate, timeout=15.0, interval=0.15, description='condition'):
                deadline = time.monotonic() + timeout
                scratch = out / 'native-_poll-bounds.json'
                last = None
                while time.monotonic() < deadline:
                    ensure_focus()
                    try:
                        last = capture_native_bounds('_poll', timeout=2.0)
                    except TimeoutError:
                        time.sleep(interval)
                        continue
                    if predicate(last):
                        if scratch.exists():
                            scratch.unlink()
                        return last
                    time.sleep(interval)
                if scratch.exists():
                    scratch.unlink()
                hint = ''
                if last:
                    interesting = [
                        (b.get('key'), b.get('label'), b.get('rect'))
                        for b in last.get('boxes', [])
                        if any(k in (b.get('key') or '') or k in (b.get('label') or '')
                               for k in ('session.panel', 'aside', '环境', 'sidebar.files', 'sidebar.terminal', 'sidebar.right', 'sidebar-document', 'sidebar.document', '关闭文件', '打开方式', '正在加载', '无法打开', 'History Workspace', '读取失败', 'Shell', 'README', 'guide.txt', '终端'))
                    ][:20]
                    hint = f'; last={interesting}'
                raise TimeoutError(f'timed out waiting for native bbox {description}{hint}')

            def snap(name):
                ensure_focus()
                time.sleep(.25)
                if not native:
                    raw_bounds = subprocess.check_output(
                        [*probe, 'bounds', name], timeout=10, creationflags=no_window)
                    (out / f'original-{name}-bounds.json').write_bytes(raw_bounds)
                    bounds_map[name] = json.loads(raw_bounds.decode('utf-8'))
                else:
                    bounds_map[name] = capture_native_bounds(name)
                times[name] = round((time.monotonic() - started) * 1000)
                print(engine, name, times[name])

            # Case 04: Restored history conversation.
            if native:
                poll_native_bounds(
                    lambda s: _has_box(s, 'region:transcript', 100.0, 40.0)
                    and _has_box(s, 'region:composer', 100.0, 40.0)
                    and _has_box(s, 'button:会话面板', 10.0, 10.0)
                    and _has_box(s, 'control:composer.send', 10.0, 10.0),
                    timeout=35.0,
                    interval=0.25,
                    description='case 04 transcript',
                )
            else:
                subprocess.run([*probe, 'history'], timeout=95, check=True, creationflags=no_window)
            snap('04')
            if native and not _has_box(bounds_map.get('04'), 'region:sidebar', 50.0, 50.0):
                toggle_pos = native_center('04', 'slot:left-sidebar-toggle', (round(26 * scale_est), round(20 * scale_est)))
                click(*toggle_pos)
                poll_native_bounds(
                    lambda s: _has_box(s, 'region:sidebar', 100.0, 100.0),
                    timeout=10.0,
                    description='sidebar expanded for 04',
                )
                snap('04')

            # Case 14: Session panel show & hide toggle (on case 04 history session).
            if not native:
                before_sp = state()
                subprocess.run([*probe, 'toggle-session-panel'], timeout=20, check=True, creationflags=no_window)
                snap('14')
                sp_open_state = state()
                subprocess.run([*probe, 'toggle-session-panel'], timeout=20, check=True, creationflags=no_window)
                sp_closed_state = state()
            else:
                sp_pos = native_center('04', 'button:会话面板', None)
                if not sp_pos:
                    raise RuntimeError('native button:会话面板 not found in case 04 bounds')
                click(*sp_pos)
                poll_native_bounds(
                    lambda s: _has_box(s, 'region:session.panel', 180.0, 60.0),
                    timeout=10.0,
                    description='case 14 session panel opened',
                )
                snap('14')
                sp_hide_pos = native_center('14', 'button:会话面板', sp_pos)
                click(*sp_hide_pos)
                bounds_map['14_closed'] = poll_native_bounds(
                    lambda s: not _has_box(s, 'region:session.panel', 20.0, 20.0),
                    timeout=10.0,
                    description='case 14 session panel hidden',
                )

            # Case 10: Right sidebar open (tested on the saved history session where both engines support opening it).
            if not native:
                subprocess.run([*probe, 'open-rightbar'], timeout=30, check=True, creationflags=no_window)
                snap('10')
                rightbar_state = state()
                # Case 12: Right sidebar workspace files list, expand docs -> guide.txt, open README.md preview.
                subprocess.run([*probe, 'open-rightbar-files'], timeout=30, check=True, creationflags=no_window)
                snap('12')
                files_state = state()
                subprocess.run([*probe, 'open-rightbar-file-preview'], timeout=20, check=True, creationflags=no_window)
                # Case 13: Right sidebar new terminal tab.
                subprocess.run([*probe, 'open-rightbar-new-guide'], timeout=20, check=True, creationflags=no_window)
                subprocess.run([*probe, 'open-rightbar-terminal'], timeout=30, check=True, creationflags=no_window)
                snap('13')
                term_state = state()
                subprocess.run([*probe, 'close-rightbar'], timeout=20, check=True, creationflags=no_window)
            else:
                open_right_pos = (
                    native_center('04', 'button:打开右侧边栏', None)
                    or center_of(
                        '04',
                        lambda b: b.get('interactive') and b.get('role') == 'button' and '打开右侧边栏' in (b.get('label') or ''),
                        None,
                    )
                    or native_center('04', 'seat:conversation.session.header.corner', None)
                )
                if not open_right_pos:
                    raise RuntimeError('native right sidebar open toggle not found in case 04 bounds')
                click(*open_right_pos)
                poll_native_bounds(
                    lambda s: _has_box(s, 'region:sidebar.right', 100.0, 100.0),
                    timeout=15.0,
                    description='case 10 right sidebar open',
                )
                snap('10')
                # Verify Bug 1: Fullscreen expands right sidebar across full window and exits cleanly.
                full_pos = box_center(
                    bounds_map.get('10'),
                    lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '全屏',
                    None,
                )
                if not full_pos:
                    raise RuntimeError('native 全屏 button not found in case 10 bounds')
                click(*full_pos)
                full_poll = poll_native_bounds(
                    lambda s: _has_box(s, 'region:sidebar.right', 1000.0, 400.0)
                    and bool(_find_box(s, lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '退出全屏')),
                    timeout=10.0,
                    description='case 10 right sidebar fullscreen on',
                )
                time.sleep(0.25)
                _save_window_png(u, h, out / 'verify-fullscreen.png')
                exit_full_pos = box_center(
                    full_poll,
                    lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '退出全屏',
                    None,
                )
                if not exit_full_pos:
                    raise RuntimeError('native 退出全屏 button not found in fullscreen bounds')
                click(*exit_full_pos)
                poll_native_bounds(
                    lambda s: (_box_rect(s, 'region:sidebar.right') or {}).get('width', 9999.0) < 750.0
                    and bool(_find_box(s, lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '全屏')),
                    timeout=10.0,
                    description='case 10 right sidebar fullscreen off',
                )
                # Verify Bug 2: Split pane creates a second pane/tab without crashing, then closes cleanly.
                split_pos = center_of(
                    '10',
                    lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '分栏',
                    None,
                )
                if not split_pos:
                    raise RuntimeError('native 分栏 button not found in case 10 bounds')
                click(*split_pos)
                split_poll = poll_native_bounds(
                    lambda s: len([b for b in s.get('boxes', []) if b.get('visible', True) and b.get('role') == 'tab']) >= 2,
                    timeout=10.0,
                    description='case 10 right sidebar split pane opened',
                )
                time.sleep(0.25)
                _save_window_png(u, h, out / 'verify-split.png')
                close_btns = [
                    b for b in split_poll.get('boxes', [])
                    if b.get('visible', True) and b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '关闭'
                ]
                if close_btns:
                    r = close_btns[-1]['rect']
                    sc = _scale_of(split_poll)
                    click(round((r['x'] + r['width'] / 2) * sc), round((r['y'] + r['height'] / 2) * sc))
                    poll_native_bounds(
                        lambda s: len([b for b in s.get('boxes', []) if b.get('visible', True) and b.get('role') == 'tab']) == 1,
                        timeout=10.0,
                        description='case 10 right sidebar split pane closed',
                    )
                snap('10')
                # Case 12: Workspace files list + expand docs + preview README.md.
                files_entry_pos = center_of(
                    '10',
                    lambda b: b.get('interactive') and b.get('role') == 'button' and '工作区文件' in (b.get('label') or ''),
                    None,
                )
                if not files_entry_pos:
                    raise RuntimeError('native 工作区文件 button not found in case 10 bounds')
                click(*files_entry_pos)
                files_poll = poll_native_bounds(
                    lambda s: _has_box(s, 'region:sidebar.files', 150.0, 100.0)
                    and bool(_find_box(s, lambda b: 'README.md' in (b.get('label') or '')))
                    and bool(_find_box(s, lambda b: 'docs' in (b.get('label') or '')))
                    and not _find_box(s, lambda b: '读取失败' in (b.get('label') or '')),
                    timeout=15.0,
                    description='case 12 right sidebar files loaded',
                )
                docs_pos = box_center(
                    files_poll,
                    lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == 'docs',
                    None,
                )
                if docs_pos:
                    click(*docs_pos)
                    poll_native_bounds(
                        lambda s: bool(_find_box(s, lambda b: 'guide.txt' in (b.get('label') or ''))),
                        timeout=10.0,
                        description='case 12 nested guide.txt expanded',
                    )
                snap('12')
                readme_pos = center_of(
                    '12',
                    lambda b: b.get('interactive') and b.get('role') == 'button' and 'README.md' in (b.get('label') or ''),
                    None,
                )
                readme_poll = None
                if readme_pos:
                    click(*readme_pos)
                    try:
                        readme_poll = poll_native_bounds(
                            lambda s: _has_box(s, 'slot:sidebar-document', 200.0, 200.0)
                            and _has_box(s, 'region:sidebar.document', 200.0, 200.0)
                            and not _find_box(s, lambda b: '无法打开该文件' in (b.get('label') or ''))
                            and not _find_box(s, lambda b: '正在加载文件' in (b.get('label') or ''))
                            and bool(_find_box(s, lambda b: b.get('key') == 'region:sidebar.document' and 'History Workspace' in (b.get('label') or ''))),
                            timeout=15.0,
                            description='case 12 README.md preview rendered content',
                        )
                    except TimeoutError:
                        _save_window_png(u, h, out / 'verify-file-preview-fail.png')
                        raise
                    time.sleep(0.35)
                    _save_window_png(u, h, out / 'verify-file-preview.png')
                # Case 13: Open new guide tab -> check 选择 Shell -> open terminal.
                new_tab_pos = (
                    box_center(
                        readme_poll,
                        lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '新标签页',
                        None,
                    )
                    or center_of(
                        '12',
                        lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '新标签页',
                        None,
                    )
                )
                if new_tab_pos:
                    click(*new_tab_pos)
                    guide_poll = poll_native_bounds(
                        lambda s: bool(_find_box(s, lambda b: b.get('interactive') and '新建终端' in (b.get('label') or ''))),
                        timeout=10.0,
                        description='case 13 new guide tab opened',
                    )
                    shell_btn_pos = box_center(
                        guide_poll,
                        lambda b: b.get('interactive') and (b.get('label') or '').strip() == '选择 Shell',
                        None,
                    )
                    if shell_btn_pos:
                        click(*shell_btn_pos)
                        poll_native_bounds(
                            lambda s: bool(_find_box(s, lambda b: b.get('zLayer') == 'popup' and any(
                                w in (b.get('label') or '').lower() for w in ('powershell', 'command prompt', 'cmd', 'pwsh')
                            ))),
                            timeout=12.0,
                            description='case 13 shell picker populated',
                        )
                        key(27)
                        time.sleep(0.15)
                    new_term_pos = box_center(
                        guide_poll,
                        lambda b: b.get('interactive') and b.get('role') == 'button' and '新建终端' in (b.get('label') or ''),
                        None,
                    )
                else:
                    new_term_pos = None
                if not new_term_pos:
                    raise RuntimeError('native 新建终端 button not found for case 13')
                click(*new_term_pos)
                term_poll = poll_native_bounds(
                    lambda s: bool(_find_box(
                        s,
                        lambda b: b.get('key') == 'region:sidebar.terminal'
                        and b.get('label') == '终端'
                        and (b.get('rect') or {}).get('width', 0) >= 200.0
                        and (b.get('rect') or {}).get('height', 0) >= 100.0,
                    )),
                    timeout=15.0,
                    description='case 13 right sidebar terminal opened',
                )
                time.sleep(0.4)
                term_tabs = [
                    b for b in term_poll.get('boxes', [])
                    if b.get('visible', True) and b.get('role') == 'tab' and any(
                        w in (b.get('label') or '').lower() for w in ('cmd', 'powershell', 'pwsh', '终端')
                    )
                ]
                if len(term_tabs) != 1:
                    raise RuntimeError(f'expected strictly 1 terminal tab, got {len(term_tabs)}: {[t.get("label") for t in term_tabs]}')
                _save_window_png(u, h, out / 'verify-terminal.png')
                snap('13')
                close_right_pos = (
                    center_of(
                        '13',
                        lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() in ('收起右侧边栏', '关闭右侧边栏'),
                        None,
                    )
                    or center_of(
                        '10',
                        lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() in ('收起右侧边栏', '关闭右侧边栏'),
                        None,
                    )
                    or native_center('10', 'seat:conversation.session.header.corner', None)
                )
                if not close_right_pos:
                    raise RuntimeError('native right sidebar close toggle not found in case 13/10 bounds')
                click(*close_right_pos)
                poll_native_bounds(
                    lambda s: not _has_box(s, 'region:sidebar.right', 50.0, 50.0),
                    timeout=10.0,
                    description='case 10 right sidebar closed',
                )

            # Case 01: Blank new session.
            if native:
                new_session_pos = (
                    center_of(
                        '04',
                        lambda b: b.get('interactive')
                        and b.get('role') == 'button'
                        and (b.get('label') == '新会话' or b.get('key') == 'button:新建会话')
                        and (b.get('rect') or {}).get('y', 0) > 60,
                        None,
                    )
                    or center_of(
                        '04',
                        lambda b: b.get('interactive')
                        and b.get('role') == 'button'
                        and ('新建会话' in b.get('key', '') or '新会话' in b.get('label', '')),
                        (round(140 * scale_est), round(128 * scale_est)),
                    )
                )
            else:
                st04 = state()
                new_session_pos = tuple(st04['newSession']) if st04.get('newSession') else (110, 34)
            click(*new_session_pos)
            if native:
                poll_native_bounds(
                    lambda s: not _has_box(s, 'region:transcript', 10.0, 10.0)
                    and _has_box(s, 'control:composer.editor', 100.0, 20.0),
                    timeout=10.0,
                    description='case 01 blank session',
                )
            snap('01')

            # Case 02: Typed text in composer.
            if not native:
                blank = state()
                editor_pos = tuple(blank['editor']) if blank.get('editor') else (round(work_w * 0.45), round(work_h * 0.58))
            else:
                editor_pos = native_center('01', 'control:composer.editor', (round(work_w * 0.45), round(work_h * 0.58)))
            click(*editor_pos)
            for _ in range(8):
                key(0x37)
            snap('02')
            if not native:
                typed = state()

            # Case 07: Slash menu open, move down, close & clear.
            u.keybd_event(0x11, 0, 0, 0)
            key(0x41)
            u.keybd_event(0x11, 0, 2, 0)
            key(8)
            time.sleep(.2)
            times['slashKey'] = round((time.monotonic() - started) * 1000)
            key(0xbf)
            if native:
                poll_native_bounds(
                    lambda s: _has_box(s, 'popup:slash.menu') or _has_box(s, 'popup:menu'),
                    timeout=10.0,
                    description='case 07 slash menu',
                )
            snap('07')
            if not native:
                slash_open = state()
            key(40)
            snap('down')
            key(27)
            key(8)
            if native:
                poll_native_bounds(
                    lambda s: not (_has_box(s, 'popup:slash.menu') or _has_box(s, 'popup:menu')),
                    timeout=8.0,
                    description='case 07 slash menu closed',
                )
            snap('clear')
            if not native:
                slash_closed = state()

            # Case 08: Permission menu open, switch to read-only, reopen.
            times['permissionClick'] = round((time.monotonic() - started) * 1000)
            trigger_pos = (
                native_center('01', 'control:permission.trigger', (round(work_w * 0.35), round(work_h * 0.65)))
                if native
                else tuple(state()['trigger'])
            )
            click(*trigger_pos)
            if native:
                poll_native_bounds(
                    lambda s: _has_box(s, 'popup:permission.menu', 60.0, 40.0),
                    timeout=8.0,
                    description='case 08 permission menu open',
                )
            snap('08')
            if not native:
                opened = state()
                option_pos = tuple(opened['option'])
            else:
                option_pos = (
                    native_center('08', 'button:仅可查看', None)
                    or center_of(
                        '08',
                        lambda b: b.get('interactive') and '仅可查看' in (b.get('label') or b.get('key') or ''),
                        (trigger_pos[0], trigger_pos[1] - round(60 * scale_est)),
                    )
                )
            click(*option_pos)
            if native:
                poll_native_bounds(
                    lambda s: not _has_box(s, 'popup:permission.menu')
                    and '仅可查看' in _box_label(s, 'control:permission.trigger'),
                    timeout=8.0,
                    description='case 08 permission switched to read-only',
                )
            snap('changed')
            if not native:
                changed = state()
            click(*(trigger_pos if native else tuple(changed['trigger'])))
            if native:
                poll_native_bounds(
                    lambda s: _has_box(s, 'popup:permission.menu', 60.0, 40.0),
                    timeout=8.0,
                    description='case 08 permission menu reopened',
                )
            snap('reopen')
            if not native:
                reopened = state()
            key(27)
            time.sleep(.2)

            # Case 09: Settings dialog.
            if not native:
                subprocess.run([*probe, 'open-settings'], timeout=30, check=True, creationflags=no_window)
                snap('09')
                settings_state = state()
                subprocess.run([*probe, 'close-settings'], timeout=20, check=True, creationflags=no_window)
            else:
                settings_pos = (
                    native_center('01', 'button:设置', None)
                    or center_of(
                        '01',
                        lambda b: b.get('interactive') and b.get('role') == 'button' and (b.get('label') or '').strip() == '设置',
                        None,
                    )
                )
                if not settings_pos:
                    raise RuntimeError('native button:设置 not found in case 01 bounds')
                click(*settings_pos)
                poll_native_bounds(
                    lambda s: _has_box(s, 'dialog:settings', 200.0, 200.0)
                    and bool(_find_box(s, lambda b: b.get('zLayer') == 'dialog' and any(
                        w in (b.get('label') or '') for w in ('通用', '模型')
                    ))),
                    timeout=15.0,
                    description='case 09 settings dialog',
                )
                snap('09')
                key(27)
                try:
                    poll_native_bounds(
                        lambda s: not _has_box(s, 'dialog:settings', 100.0, 100.0),
                        timeout=3.0,
                        description='case 09 settings dialog closed via Escape',
                    )
                except TimeoutError:
                    # Fallback: click the left mask backdrop outside dialog:settings, then press Escape.
                    dlg_rect = _box_rect(bounds_map.get('09'), 'dialog:settings') or {'x': 230}
                    mask_x = max(20, round(min(100.0, dlg_rect['x'] * 0.5) * scale_est))
                    mask_y = round(140 * scale_est)
                    click(mask_x, mask_y)
                    key(27)
                    poll_native_bounds(
                        lambda s: not _has_box(s, 'dialog:settings', 100.0, 100.0),
                        timeout=10.0,
                        description='case 09 settings dialog closed',
                    )

            # Case 11: Collapsed left sidebar.
            if not native:
                subprocess.run([*probe, 'collapse-sidebar'], timeout=20, check=True, creationflags=no_window)
                snap('11')
                collapsed_state = state()
            else:
                collapse_left_pos = native_center('01', 'slot:left-sidebar-toggle', None)
                if not collapse_left_pos:
                    raise RuntimeError('native slot:left-sidebar-toggle not found in case 01 bounds')
                click(*collapse_left_pos)
                poll_native_bounds(
                    lambda s: not _has_box(s, 'region:sidebar', 10.0, 10.0)
                    and _box_label(s, 'slot:left-sidebar-toggle') == '打开侧边栏',
                    timeout=10.0,
                    description='case 11 left sidebar collapsed',
                )
                snap('11')

            if not native:
                checks_out = {
                    '04': _has_box(bounds_map.get('04'), 'region:transcript', 100.0, 40.0)
                    and _has_box(bounds_map.get('04'), 'region:sidebar', 100.0, 100.0),
                    '01': bool(blank['blank']),
                    '02': bool(typed['typed']),
                    '07': bool(slash_open['slashMenu'] and not slash_closed['slashMenu']),
                    '08': bool(opened['menu'] and not opened['readOnly'] and changed['readOnly']
                               and not changed['menu'] and reopened['menu'] and reopened['readOnly']),
                    '09': bool(settings_state['settingsOpen'] and _has_box(bounds_map.get('09'), 'dialog:settings', 200.0, 200.0)),
                    '10': bool(rightbar_state['rightbarOpen'] and _has_box(bounds_map.get('10'), 'region:sidebar.right', 100.0, 100.0)),
                    '11': bool(collapsed_state['sidebarCollapsed'] and not _has_box(bounds_map.get('11'), 'region:sidebar', 10.0, 10.0)),
                    '12': bool(files_state.get('filesLoaded') and files_state.get('nestedFileVisible') and _has_box(bounds_map.get('12'), 'region:sidebar.files', 150.0, 100.0)),
                    '13': bool(term_state.get('terminalReady') and _has_box(bounds_map.get('13'), 'region:sidebar.terminal', 200.0, 100.0)),
                    '14': bool(sp_open_state.get('sessionPanelOpen') and not sp_closed_state.get('sessionPanelOpen') and _has_box(bounds_map.get('14'), 'region:session.panel', 180.0, 60.0)),
                }
            else:
                checks_out = native_checks(bounds_map)

            key(27)
            if native:
                check(u.PostMessageW(h, 0x10, 0, 0))
            else:
                subprocess.run([official, fixture, '--quit', port, str(pid)],
                               env=env_node, check=True, timeout=10, creationflags=no_window)

            observation = {'elapsedMs': times, 'checks': checks_out}
            if not native:
                observation['permissionItems'] = opened['items']
                observation['sidebarOpen'] = blank.get('sidebarOpen')
            else:
                sidebar_box = _box_rect(bounds_map.get('01'), 'region:sidebar')
                observation['sidebarOpen'] = bool(sidebar_box)
                if sidebar_box:
                    observation['sidebarWidth'] = sidebar_box.get('width')
            return observation

        stderr_path = None
        if native:
            env['RUST_BACKTRACE'] = '1'
            stderr_path = out / 'native-stderr.log'
        return measure(args, env, workspace, interact, classify=native, stderr_path=stderr_path)

    for engine in ['original', 'native']:
        try:
            report[engine] = run(engine)
        except Exception:
            traceback.print_exc()
        (out / 'jobs.json').write_text(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
