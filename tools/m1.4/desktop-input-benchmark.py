"""Windows x64, CPython 3.12 + Pillow. Isolated locked Desktop comparison.
Native hit targets are calibrated to the development machine's dark theme and DPI.
Never send global input. Fail closed if the expected empty composer isn't visible.
"""
import hashlib
import json
import socket
import winreg
import os
import time
import tempfile
import subprocess
from pathlib import Path

from desktop_input import capture, click, window
from desktop_job import measure, user as u, check

here = Path(__file__).resolve().parent
out = here.parents[1] / 'target'
native = out / 'debug/dshr.exe'
official = Path(os.environ['DSHR_DESKTOP_DSH'])
node = dict(os.environ, ELECTRON_RUN_AS_NODE='1')


def latest_reply(im):
    # Binarized glyphs of the actual question and response, captured after layout
    # settled. A visible composer over loading placeholders is insufficient.
    for box, expected in (
        ((1382, 512, 1640, 565), 'aa79118e1d2e6c43030ca2ad8b6b69c0b1c7eee3254a5132943ca0b4e957ce90'),
        ((540, 980, 1110, 1020), 'b71e4e9a2e29606dab9afe7bd1e68ae70e022747b6205bc686ad873f07d1e730'),
    ):
        mask = im.crop(box).convert('L').point(lambda x: 255 if x > 190 else 0)
        if hashlib.sha256(mask.tobytes()).hexdigest() != expected:
            return False
    return True


def native_input(pid, started, scenario):
    history = scenario == 'history'
    y = 1155 if history else 744
    button = (1787, 1292 if history else 880)
    sent = False
    while time.monotonic() - started < 20:
        time.sleep(.02)
        h = window(pid)
        if not h:
            continue
        im = capture(h)
        if im.size != (1949, 1394) or (history and not latest_reply(im)):
            continue
        text = im.crop((580, y-35, 810, y+35)).convert('L')
        white = sum(v > 190 for v in text.getdata())
        if not sent and im.getpixel(button) == (75, 94, 130) and text.getextrema()[1] > 100 and white < 150:
            click(h, 790, y)
            time.sleep(.10)
            for char in 'WWWWWWWW':
                check(u.PostMessageW(h, 0x102, ord(char), 1))
            sent = True
        elif sent and white > 500 and im.getpixel(button)[2] > 220:
            ready = round(1000 * (time.monotonic() - started))
            im.save(out / f'rt04-{scenario}.png')
            time.sleep(1)
            check(u.PostMessageW(h, 0x10, 0, 0))
            return ready
    if h:
        im.save(out / 'rt04-failure.png')
    raise TimeoutError(f'composer not verified, input sent={sent}')


def run(root, scenario, engine):
    home = root / engine
    env = dict(os.environ, DSH_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE', 'DSHR_FORCE_MOCK'):
        env.pop(key, None)
    workspace = root / 'history workspace'
    workspace.mkdir(exist_ok=True)
    if engine == 'native':
        env['DSHR_DESKTOP_HOME'] = str(home)
        result = measure([native], env, workspace, lambda pid, start: native_input(pid, start, scenario))
        if result['created'] != 1 or len(result['events']) != 2 or result['events'][1][1] != 'exit':
            raise RuntimeError(result)
        return result

    profile = root / 'electron'
    profile.mkdir(exist_ok=True)
    (profile / 'DevToolsActivePort').unlink(missing_ok=True)
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = str(listener.getsockname()[1])

    def interact(pid, started):
        probe = ['node', here / 'desktop-input-probe.mjs', profile]
        if scenario == 'history':
            probe.append('desktop-history-benchmark')
        subprocess.run(probe, timeout=90, check=True)
        ready = round(1000 * (time.monotonic() - started))
        time.sleep(1)
        subprocess.run([official, fixture, '--quit', port, str(pid)], env=node, check=True, timeout=10)
        return ready

    return measure([official, f'--user-data-dir={profile}', f'--inspect=127.0.0.1:{port}',
                    '--remote-debugging-port=0', '--disable-background-networking',
                    '--proxy-server=http://127.0.0.1:9'], env, workspace, interact)


fixture = here / 'desktop-startup-fixture.mjs'
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r'Software\Classes\dsh\shell\open\command') as key:
    if winreg.QueryValue(key, '') != f'"{official}" "%1"':
        raise RuntimeError('unexpected protocol handler')
report = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in (native, official)}
report['runs'] = []
for scenario in ('history', 'blank'):
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        if scenario == 'history':
            data = json.loads(subprocess.check_output(
                [official, fixture, official.parent / 'resources', root, '1000'], env=node))
            del data['workspace']
            report['fixture'] = data
        engines = ['native', 'original']
        for index in range(4):
            for engine in engines:
                row = run(root, scenario, engine)
                print(scenario, index, engine, row['inputMs'], row['treePeakSampledBytes'], flush=True)
                report['runs'].append(dict(row, scenario=scenario, engine=engine, launch=index))
                (out / 'rt04-input.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
            engines.reverse()
