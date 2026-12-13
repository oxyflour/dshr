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

from PIL import ImageGrab, ImageChops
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
report = {'screen': [u.GetSystemMetrics(0), u.GetSystemMetrics(1)], 'dpi': u.GetDpiForSystem()}
for path in [official.parent / 'resources/app.asar', root / 'dshr.exe']:
    with path.open('rb') as f:
        report[path.name] = hashlib.file_digest(f, 'sha256').hexdigest()
shader_dir = Path((root / 'shader-path.txt').read_text('utf-8-sig').strip())
shader_dir.mkdir(parents=True, exist_ok=True)
for shader in root.glob('*.hlsl'):
    shutil.copy(shader, shader_dir)
if report['screen'] != [1780, 1072] or report['dpi'] != 168:
    raise RuntimeError(f"Uncalibrated Sandbox display: {report}")
report['fixture'] = json.loads(subprocess.check_output(
    [official, fixture, official.parent / 'resources', data, '3'], env=env_node, timeout=60))
print(report)
workspace = data / 'history workspace'


def glyphs(image, box):
    mask = image.crop(box).convert('L').point(lambda v: 255 if v < 148 else 0)
    return hashlib.sha256(mask.tobytes()).hexdigest()


def native_checks(frames):
    # Reviewed light-theme glyphs at 168 DPI. The caret lies outside the digit mask.
    def send(name):
        return frames[name].getpixel((1489, 697))[0]

    def selected(name, y):
        return frames[name].getpixel((850, y))[0] < 245

    menu = (340, 560, 709, 655)
    return {
        '04': glyphs(frames['04'], (300, 315, 1440, 565)) ==
              '3c1fc1476d82f1f144f890c1ef0b6e8ab56fe5fc986eef550cac60cbf779ab40',
        '01': glyphs(frames['01'], (654, 330, 1123, 410)) ==
              'e8f5c80791a21fab291cbf7758e7d1b39808624b9dc871c4b48424fa9ddbcdad' and send('01') > 150,
        '02': glyphs(frames['02'], (256, 544, 373, 602)) ==
              '145f6661f1866d40455a3b5dc48f320c4648464da0e57ec41ff74a663ac59f4c' and send('02') < 100,
        '07': glyphs(frames['07'], (252, 139, 550, 275)) ==
              'e46acc3ad955b1cd45319ed131df0767dd70abc82a08ab81f2d692a1f219062b'
              and selected('07', 165) and not selected('07', 230)
              and not selected('down', 165) and selected('down', 230)
              and glyphs(frames['clear'], (654, 330, 1123, 410)) == glyphs(frames['01'], (654, 330, 1123, 410))
              and send('clear') > 150,
        '08': glyphs(frames['08'], menu) == '0e8e88fdb0ccbfddd1199e24d3ccf430b52635cd7c74ee12370164436a6f172e'
              and glyphs(frames['reopen'], menu) == '8885902e5f159b4ec5786f203d06b181a28d6ae88b74eaff35f8efb98403a22d'
              and glyphs(frames['changed'], menu) == glyphs(frames['clear'], menu),
    }


def click(x, y):
    check(u.SetCursorPos(x, y))
    time.sleep(.12)
    u.mouse_event(2, 0, 0, 0, 0)
    u.mouse_event(4, 0, 0, 0, 0)
    time.sleep(.25)
    u.SetCursorPos(1750, 940)


def key(code):
    u.keybd_event(code, 0, 0, 0)
    u.keybd_event(code, 0, 2, 0)
    time.sleep(.08)


def run(engine):
    home = data / engine
    native = engine == 'native'
    env = dict(os.environ, DSH_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'),
               DSHR_DESKTOP_HOME=str(home), DSHR_DESKTOP_DSH=str(official))
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = str(listener.getsockname()[1])
    args = [root / 'dshr.exe'] if native else [
        official, f'--user-data-dir={profile}', '--disable-background-networking', '--proxy-server=http://127.0.0.1:9',
        f'--inspect=127.0.0.1:{port}', '--remote-debugging-port=0']
    times = {}
    frames = {}

    def interact(pid, started):
        print(engine, pid)
        probe = [root / 'node.exe', Path(__file__).with_name('desktop-parity-ready.mjs'), profile]
        if not native:
            subprocess.run(probe, timeout=95, check=True)

        def state():
            return json.loads(subprocess.check_output([*probe, 'state'], timeout=10))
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
        u.SetCursorPos(1750, 940)

        def grab():
            if u.GetForegroundWindow() != h:
                raise RuntimeError('test window lost focus')
            return ImageGrab.grab((0, 0, 1780, 988))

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
            print(engine, name, times[name])

        if native:
            while time.monotonic() - started < 35:
                time.sleep(.3)
                image = grab()
                if sum(image.crop((300, 315, 1440, 565)).convert('L').histogram()[:130]) > 12000:
                    break
            else:
                raise TimeoutError('history did not render')
        else:
            click(45, 34)
            subprocess.run([*probe, 'history'], timeout=95, check=True)
        snap('04')
        click(*((120, 74) if native else (110, 34)))
        snap('01')
        if not native:
            blank = state()
        click(460, 568)
        for _ in range(8):
            key(0x37)
        snap('02')
        if not native:
            typed = state()
        u.keybd_event(0x11, 0, 0, 0)
        key(0x41)
        u.keybd_event(0x11, 0, 2, 0)
        key(8)
        for _ in range(30):
            if grab().getpixel((1489, 697) if native else (1480, 664))[0] > 150:
                break
            time.sleep(.1)
        else:
            raise RuntimeError('editor did not clear before slash')
        times['slashKey'] = round((time.monotonic() - started)*1000)
        key(0xbf)
        snap('07')
        key(40)
        snap('down')
        key(27)
        key(8)
        snap('clear')
        times['permissionClick'] = round((time.monotonic() - started)*1000)
        click(*((425, 707) if native else state()['trigger']))
        snap('08')
        if not native:
            opened = state()
        click(*((400, 591) if native else opened['option']))
        snap('changed')
        if not native:
            changed = state()
        click(*((408, 707) if native else changed['trigger']))
        snap('reopen')
        if not native:
            reopened = state()
            checks = {
                '04': sum(frames['04'].crop((300, 330, 1440, 610)).convert('L').histogram()[:130]) > 12000,
                '01': blank['blank'] and frames['01'].getpixel((1480, 664))[0] > 150,
                '02': typed['typed'] and frames['02'].getpixel((1480, 664))[0] < 100,
                '07': all((frames[step].getpixel((850, y))[0] < 245) == selected
                          for step, y, selected in [('07',236,True), ('07',296,False), ('down',236,False),
                                                    ('down',296,True), ('clear',296,False)])
                      and frames['clear'].getpixel((1480, 664))[0] > 150,
                '08': opened['menu'] and not opened['readOnly'] and changed['readOnly']
                      and not changed['menu'] and reopened['menu'] and reopened['readOnly'],
            }
        key(27)
        if native:
            check(u.PostMessageW(h, 0x10, 0, 0))
        else:
            subprocess.run([official, fixture, '--quit', port, str(pid)], env=env_node, check=True, timeout=10)
        observation = {'elapsedMs': times, 'checks': native_checks(frames) if native else checks}
        if not native:
            observation['permissionItems'] = opened['items']
        return observation

    return measure(args, env, workspace, interact, classify=native)


for engine in ['original', 'native']:
    try:
        report[engine] = run(engine)
    except Exception:
        traceback.print_exc()
        ImageGrab.grab().save(out / f'{engine}-error.png')
    (out / 'jobs.json').write_text(json.dumps(report, indent=2))
