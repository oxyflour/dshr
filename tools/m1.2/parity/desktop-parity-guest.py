"""Run only in the disposable guest. No input is sent to the host desktop."""
import ctypes as c
import json
import hashlib
import os
from pathlib import Path
import socket
import shutil
import subprocess
import time
import traceback

from PIL import ImageChops


def _diff_pixels(a, b, box, threshold=16):
    diff = ImageChops.difference(a.crop(box), b.crop(box)).convert('L')
    return sum(diff.histogram()[threshold:])


def _scale_of(bounds_snap, image=None):
    if bounds_snap:
        scale = (bounds_snap.get('viewport') or {}).get('scale')
        if scale:
            return float(scale)
    if image is not None and image.width >= 1600:
        return 1.75
    return 1.25


def _box_rect(bounds_snap, key):
    if not bounds_snap:
        return None
    return next((b.get('rect') for b in bounds_snap.get('boxes', []) if b.get('key') == key), None)


def _box_px(bounds_snap, key, image, pad=0, fallback=None):
    rect = _box_rect(bounds_snap, key)
    if not rect:
        return fallback
    scale = _scale_of(bounds_snap, image)
    x0 = max(0, round(rect['x'] * scale) - pad)
    y0 = max(0, round(rect['y'] * scale) - pad)
    x1 = min(image.width, round((rect['x'] + rect['width']) * scale) + pad)
    y1 = min(image.height, round((rect['y'] + rect['height']) * scale) + pad)
    if x1 <= x0 or y1 <= y0:
        return fallback
    return (x0, y0, x1, y1)


def _find_send_pos(frames, bounds=None):
    im01, im02 = frames['01'], frames['02']
    candidates_x = []
    y_lo, y_hi = max(0, round(im02.height * 0.45)), min(im02.height, round(im02.height * 0.90))
    b02 = (bounds or {}).get('02')
    if b02:
        scale = _scale_of(b02, im02)
        send = _box_rect(b02, 'control:composer.send')
        if send:
            cx = round((send['x'] + send['width'] / 2) * scale)
            cy = round((send['y'] + send['height'] / 2) * scale)
            half_h = max(8, round(send['height'] * scale * 0.4))
            # Avoid the centered white arrow stem by picking a dark active pixel on the button fill.
            candidates_x = [cx + 12, cx - 12, cx + 8, cx - 8, cx]
            y_lo = max(0, cy - half_h)
            y_hi = min(im02.height, cy + half_h + 1)
    best = None
    for x in candidates_x + [1450, 1465, 1480, 1435, round(im02.width * 0.83), round(im02.width * 0.86)]:
        if not (0 <= x < im02.width):
            continue
        ys = [y for y in range(y_lo, y_hi) if im02.getpixel((x, y))[0] < 100 and im01.getpixel((x, y))[0] > 150]
        if ys and (best is None or len(ys) > len(best[1])):
            best = (x, ys)
    if best is not None:
        return (best[0], (best[1][0] + best[1][-1]) // 2)
    if candidates_x:
        return (candidates_x[0], (y_lo + y_hi) // 2)
    return (1465, 682)


def _shaded_band(image, x=850, y_min=60, y_max=520, min_height=28):
    if not (0 <= x < image.width):
        return None
    runs = []
    start = None
    for y in range(max(0, y_min), min(image.height, y_max)):
        if image.getpixel((x, y))[0] < 245:
            if start is None:
                start = y
        elif start is not None:
            runs.append((start, y - 1))
            start = None
    if start is not None:
        runs.append((start, min(image.height, y_max) - 1))
    valid = [r for r in runs if r[1] - r[0] + 1 >= min_height]
    if not valid:
        return None
    return max(valid, key=lambda r: r[1] - r[0])


def native_checks(frames, bounds=None, send_pos=None, trigger_pos=None):
    b01 = (bounds or {}).get('01')
    b02 = (bounds or {}).get('02')
    b04 = (bounds or {}).get('04')
    b07 = (bounds or {}).get('07')
    b08 = (bounds or {}).get('08')
    scale = _scale_of(b01 or b02 or b04 or b07 or b08, frames['01'])
    area_factor = max(0.25, (scale / 1.75) ** 2)

    if send_pos is None:
        send_pos = _find_send_pos(frames, bounds)
    if trigger_pos is None and b01:
        trig = _box_rect(b01, 'control:permission.trigger')
        if trig:
            trigger_pos = (round((trig['x'] + trig['width'] / 2) * scale), round((trig['y'] + trig['height'] / 2) * scale))

    slash_box = (
        _box_px(b07, 'popup:slash.menu', frames['07'])
        or _box_px(b07, 'popup:menu', frames['07'])
    )
    band_x = (slash_box[0] + slash_box[2]) // 2 if slash_box else min(frames['07'].width - 1, 850)
    band_y_min = slash_box[1] if slash_box else 60
    band_y_max = slash_box[3] if slash_box else min(frames['07'].height, 520)
    min_band_h = max(14, round(28 * scale / 1.75))

    b0 = _shaded_band(frames['07'], band_x, band_y_min, band_y_max, min_band_h)
    b1 = _shaded_band(frames['down'], band_x, band_y_min, band_y_max, min_band_h)
    slash_moved = False
    if b0 is not None and b1 is not None:
        c0 = (b0[0] + b0[1]) // 2
        c1 = (b1[0] + b1[1]) // 2
        step_lo = max(18, round(35 * scale / 1.75))
        step_hi = max(45, round(85 * scale / 1.75))
        slash_moved = (
            step_lo <= (c1 - c0) <= step_hi
            and frames['clear'].getpixel((band_x, c0))[0] >= 245
            and frames['clear'].getpixel((band_x, c1))[0] >= 245
        )
    slash_bound_ok = not b07 or any(
        b.get('key') in ('popup:menu', 'popup:slash.menu') for b in b07.get('boxes', [])
    )

    main_04 = _box_px(b04, 'region:main', frames['04'])
    if main_04:
        transcript_04_box = (
            main_04[0],
            main_04[1],
            main_04[2],
            max(main_04[1] + 40, round(main_04[3] * 0.65)),
        )
        rail_box = (
            main_04[0] + round(6 * scale),
            round(frames['04'].height * 0.35),
            min(main_04[2], main_04[0] + round(44 * scale)),
            round(frames['04'].height * 0.65),
        )
    else:
        transcript_04_box = (300, 315, min(frames['04'].width, 1440), min(frames['04'].height, 565))
        rail_box = (16, 400, 72, min(frames['04'].height, 580))

    main_01 = _box_px(b01, 'region:main', frames['01'])
    if main_01:
        mw = main_01[2] - main_01[0]
        mh = main_01[3] - main_01[1]
        hero_box = (
            main_01[0] + round(mw * 0.15),
            main_01[1] + round(mh * 0.20),
            main_01[2] - round(mw * 0.15),
            main_01[3] - round(mh * 0.30),
        )
        diff_01_04_box = (main_01[0], main_01[1], main_01[2], max(main_01[1] + 40, round(main_01[3] * 0.65)))
    else:
        hero_box = (500, 280, min(frames['01'].width, 1280), min(frames['01'].height, 520))
        diff_01_04_box = (300, 300, min(frames['01'].width, 1440), min(frames['01'].height, 565))

    editor_box = _box_px(
        b02 or b01, 'control:composer.editor', frames['02'], pad=4,
        fallback=(250, 500, min(frames['02'].width, 560), min(frames['02'].height, 650)),
    )
    slash_diff_box = (
        _box_px(b07, 'popup:slash.menu', frames['07'], pad=8)
        or _box_px(b07, 'popup:menu', frames['07'], pad=8)
        or (250, 70, min(frames['07'].width, 1520), min(frames['07'].height, 480))
    )
    slash_clear_box = (
        _box_px(b07, 'popup:slash.menu', frames['clear'], pad=8)
        or _box_px(b07, 'popup:menu', frames['clear'], pad=8)
        or (260, 70, min(frames['clear'].width, 1520), min(frames['clear'].height, 500))
    )

    ty = trigger_pos[1] if trigger_pos else send_pos[1]
    default_menu_box = (
        (
            max(0, trigger_pos[0] - round(80 * scale)),
            max(40, ty - round(160 * scale)),
            min(frames['08'].width, trigger_pos[0] + round(140 * scale)),
            max(60, ty - round(12 * scale)),
        )
        if trigger_pos
        else (340, max(100, ty - 260), 660, max(140, ty - 24))
    )
    menu_box = _box_px(b08, 'popup:permission.menu', frames['08'], pad=4, fallback=default_menu_box)
    default_trigger_box = (
        (
            max(0, trigger_pos[0] - round(50 * scale)),
            max(0, ty - round(18 * scale)),
            min(frames['08'].width, trigger_pos[0] + round(100 * scale)),
            min(frames['08'].height, ty + round(18 * scale)),
        )
        if trigger_pos
        else (340, max(0, ty - 28), 630, min(frames['08'].height, ty + 28))
    )
    trigger_box = _box_px(b01, 'control:permission.trigger', frames['08'], pad=4, fallback=default_trigger_box)
    perm_bound_ok = not b08 or any(
        b.get('key') == 'popup:permission.menu' for b in b08.get('boxes', [])
    )

    return {
        '04': (
            sum(frames['04'].crop(transcript_04_box).convert('L').histogram()[:130]) > round(12000 * area_factor)
            and sum(frames['04'].crop(rail_box).convert('L').histogram()[:130]) > max(6, round(20 * area_factor))
        ),
        '01': (
            sum(frames['01'].crop(hero_box).convert('L').histogram()[:130]) > round(2000 * area_factor)
            and _diff_pixels(frames['01'], frames['04'], diff_01_04_box) > round(10000 * area_factor)
            and frames['01'].getpixel(send_pos)[0] > 150
        ),
        '02': (
            _diff_pixels(frames['02'], frames['01'], editor_box) > round(300 * area_factor)
            and frames['02'].getpixel(send_pos)[0] < 100
        ),
        '07': (
            _diff_pixels(frames['07'], frames['01'], slash_diff_box) > round(5000 * area_factor)
            and slash_bound_ok
            and slash_moved
            and _diff_pixels(frames['clear'], frames['01'], slash_clear_box) < max(40, round(160 * area_factor))
            and frames['clear'].getpixel(send_pos)[0] > 150
        ),
        '08': (
            _diff_pixels(frames['08'], frames['clear'], menu_box) > round(500 * area_factor)
            and perm_bound_ok
            and _diff_pixels(frames['changed'], frames['clear'], menu_box) < max(40, round(160 * area_factor))
            and _diff_pixels(frames['changed'], frames['clear'], trigger_box) > round(200 * area_factor)
            and _diff_pixels(frames['reopen'], frames['changed'], menu_box) > round(500 * area_factor)
            and _diff_pixels(frames['reopen'], frames['08'], menu_box) >= max(20, round(40 * area_factor))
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
                # Fall back to the largest display mode available if none meets 1200 logical px.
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
    from PIL import ImageGrab
    from desktop_job import measure, user as u, check, kernel
    from desktop_input import window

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
    area_est = max(0.25, (scale_est / 1.75) ** 2)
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
        bbox_supported = [native]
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
        frames = {}
        bounds_map = {}

        def box_center(case_name, predicate, fallback=None):
            snap_bounds = bounds_map.get(case_name)
            if not snap_bounds:
                return fallback
            scale = _scale_of(snap_bounds)
            for box in snap_bounds.get('boxes', []):
                if predicate(box):
                    rect = box.get('rect')
                    if rect:
                        return (
                            round((rect['x'] + rect['width'] / 2) * scale),
                            round((rect['y'] + rect['height'] / 2) * scale),
                        )
            return fallback

        def native_center(case_name, box_key, fallback):
            return box_center(case_name, lambda b: b.get('key') == box_key, fallback)

        def interact(pid, started):
            print(engine, pid)
            probe = [root / 'node.exe', Path(__file__).with_name('desktop-parity-ready.mjs'), profile]
            if not native:
                subprocess.run(probe, timeout=95, check=True, creationflags=no_window)

            def state():
                return json.loads(subprocess.check_output([*probe, 'state'], timeout=10, creationflags=no_window))
            while not (h := window(pid)):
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

            def grab():
                fg = u.GetForegroundWindow()
                if fg != h:
                    if u.IsWindow(h):
                        u.SetForegroundWindow(h)
                        time.sleep(.15)
                        fg = u.GetForegroundWindow()
                    if fg != h:
                        title = c.create_unicode_buffer(256)
                        cls = c.create_unicode_buffer(256)
                        if fg:
                            u.GetWindowTextW(fg, title, 256)
                            u.GetClassNameW(fg, cls, 256)
                        raise RuntimeError(f'test window lost focus to {cls.value!r} {title.value!r}')
                return ImageGrab.grab(work_box)

            def snap(name):
                time.sleep(.35)
                im = grab()
                deadline = time.monotonic() + 6
                while True:
                    time.sleep(.18)
                    current = grab()
                    # Allow only a caret-sized change between consecutive frames.
                    if sum(ImageChops.difference(im, current).convert('L').histogram()[16:]) < 160:
                        break
                    if time.monotonic() > deadline:
                        raise TimeoutError(name + ' did not stabilize')
                    im = current
                current.save(out / f'{engine}-{name}.png')
                frames[name] = current
                times[name] = round((time.monotonic() - started)*1000)
                if not native and name in ('01', '02', '04', '07', '08'):
                    try:
                        raw_bounds = subprocess.check_output(
                            [*probe, 'bounds', name], timeout=10, creationflags=no_window)
                        (out / f'original-{name}-bounds.json').write_bytes(raw_bounds)
                        bounds_map[name] = json.loads(raw_bounds.decode('utf-8'))
                    except Exception:
                        traceback.print_exc()
                elif native and bbox_supported[0] and name in ('01', '02', '04', '07', '08'):
                    target_bounds = out / f'native-{name}-bounds.json'
                    if target_bounds.exists():
                        target_bounds.unlink()
                    bbox_trigger.write_text(name, 'utf8')
                    wait_until = time.monotonic() + 2.5
                    while time.monotonic() < wait_until:
                        if target_bounds.is_file():
                            bounds_map[name] = json.loads(target_bounds.read_text('utf8'))
                            break
                        time.sleep(0.05)
                    if not target_bounds.is_file() and bbox_trigger.exists():
                        try:
                            bbox_trigger.unlink()
                        except OSError:
                            pass
                        bbox_supported[0] = False
                print(engine, name, times[name])

            if native:
                history_crop = (
                    round(work_w * 0.24),
                    round(work_h * 0.22),
                    round(work_w * 0.86),
                    round(work_h * 0.62),
                )
                while time.monotonic() - started < 35:
                    time.sleep(.3)
                    image = grab()
                    if sum(image.crop(history_crop).convert('L').histogram()[:130]) > round(10000 * area_est):
                        break
                else:
                    raise TimeoutError('history did not render')
            else:
                subprocess.run([*probe, 'history'], timeout=95, check=True, creationflags=no_window)
            snap('04')
            if native and not _box_rect(bounds_map.get('04'), 'region:sidebar'):
                toggle_pos = native_center('04', 'slot:left-sidebar-toggle', (round(26 * scale_est), round(20 * scale_est)))
                click(*toggle_pos)
                snap('04')
            if native:
                new_session_pos = (
                    box_center(
                        '04',
                        lambda b: b.get('interactive')
                        and b.get('role') == 'button'
                        and (b.get('label') == '新会话' or b.get('key') == 'button:新建会话')
                        and (b.get('rect') or {}).get('y', 0) > 60,
                        None,
                    )
                    or box_center(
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
            snap('01')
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
            send_pos = _find_send_pos(frames, bounds_map)
            send_x, send_y = send_pos
            u.keybd_event(0x11, 0, 0, 0)
            key(0x41)
            u.keybd_event(0x11, 0, 2, 0)
            key(8)
            for _ in range(30):
                if grab().getpixel((send_x, send_y))[0] > 150:
                    break
                time.sleep(.1)
            else:
                raise RuntimeError('editor did not clear before slash')
            times['slashKey'] = round((time.monotonic() - started)*1000)
            key(0xbf)
            if native:
                main_01 = _box_px(bounds_map.get('01'), 'region:main', frames['01']) or (
                    round(work_w * 0.22), 0, round(work_w * 0.88), work_h
                )
                slash_wait_box = (
                    main_01[0],
                    round(work_h * 0.08),
                    main_01[2],
                    max(round(work_h * 0.14), send_y - round(24 * scale_est)),
                )
                slash_band_x = (slash_wait_box[0] + slash_wait_box[2]) // 2
                slash_band_w = max(14, round(28 * scale_est / 1.75))
                for _ in range(60):
                    im_slash = grab()
                    if (
                        _diff_pixels(im_slash, frames['01'], slash_wait_box) > round(1500 * area_est)
                        and _shaded_band(
                            im_slash,
                            slash_band_x,
                            slash_wait_box[1],
                            slash_wait_box[3],
                            slash_band_w,
                        )
                        is not None
                    ):
                        break
                    time.sleep(.1)
            snap('07')
            key(40)
            snap('down')
            key(27)
            key(8)
            snap('clear')
            times['permissionClick'] = round((time.monotonic() - started)*1000)
            trigger_pos = (
                native_center('01', 'control:permission.trigger', (round(work_w * 0.35), send_y))
                if native
                else tuple(state()['trigger'])
            )
            click(*trigger_pos)
            snap('08')
            if not native:
                opened = state()
                option_pos = tuple(opened['option'])
            else:
                option_pos = (
                    native_center('08', 'button:仅可查看', None)
                    or box_center(
                        '08',
                        lambda b: b.get('interactive') and '仅可查看' in (b.get('label') or b.get('key') or ''),
                        (trigger_pos[0], trigger_pos[1] - round(60 * scale_est)),
                    )
                )
            click(*option_pos)
            snap('changed')
            if not native:
                changed = state()
            click(*(trigger_pos if native else tuple(changed['trigger'])))
            snap('reopen')
            if not native:
                reopened = state()
                b04_orig = bounds_map.get('04')
                b07_orig = bounds_map.get('07')
                main_04_orig = _box_px(b04_orig, 'region:main', frames['04'])
                crop_04_orig = (
                    (main_04_orig[0], main_04_orig[1], main_04_orig[2], round(main_04_orig[3] * 0.65))
                    if main_04_orig
                    else (round(work_w * 0.22), round(work_h * 0.22), round(work_w * 0.86), round(work_h * 0.62))
                )
                slash_orig = (
                    _box_px(b07_orig, 'popup:slash.menu', frames['07'])
                    or _box_px(b07_orig, 'popup:menu', frames['07'])
                )
                orig_band_x = (slash_orig[0] + slash_orig[2]) // 2 if slash_orig else min(frames['07'].width - 1, 850)
                orig_band_y0 = slash_orig[1] if slash_orig else 60
                orig_band_y1 = slash_orig[3] if slash_orig else min(frames['07'].height, 520)
                orig_band0 = _shaded_band(frames['07'], orig_band_x, orig_band_y0, orig_band_y1, max(14, round(28 * scale_est / 1.75)))
                orig_band1 = _shaded_band(frames['down'], orig_band_x, orig_band_y0, orig_band_y1, max(14, round(28 * scale_est / 1.75)))
                orig_slash_ok = bool(
                    orig_band0 and orig_band1
                    and orig_band1[0] > orig_band0[0]
                    and frames['clear'].getpixel((orig_band_x, (orig_band0[0] + orig_band0[1]) // 2))[0] >= 245
                    and frames['clear'].getpixel((orig_band_x, (orig_band1[0] + orig_band1[1]) // 2))[0] >= 245
                )
                checks = {
                    '04': sum(frames['04'].crop(crop_04_orig).convert('L').histogram()[:130]) > round(12000 * area_est),
                    '01': blank['blank'] and frames['01'].getpixel(send_pos)[0] > 150,
                    '02': typed['typed'] and frames['02'].getpixel(send_pos)[0] < 100,
                    '07': orig_slash_ok and frames['clear'].getpixel(send_pos)[0] > 150,
                    '08': opened['menu'] and not opened['readOnly'] and changed['readOnly']
                          and not changed['menu'] and reopened['menu'] and reopened['readOnly'],
                }
            key(27)
            if native:
                check(u.PostMessageW(h, 0x10, 0, 0))
            else:
                subprocess.run([official, fixture, '--quit', port, str(pid)],
                               env=env_node, check=True, timeout=10, creationflags=no_window)
            checks_out = (
                native_checks(frames, bounds_map or None, send_pos, trigger_pos)
                if native
                else checks
            )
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

        return measure(args, env, workspace, interact, classify=native)

    for engine in ['original', 'native']:
        try:
            report[engine] = run(engine)
        except Exception:
            traceback.print_exc()
            ImageGrab.grab().save(out / f'{engine}-error.png')
        (out / 'jobs.json').write_text(json.dumps(report, indent=2))


if __name__ == '__main__':
    main()
