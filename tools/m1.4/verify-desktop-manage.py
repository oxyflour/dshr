"""Isolated product and reference checks for settings and bundle changes."""
from concurrent.futures import Future
import hashlib
import struct
import threading
import json
import os
from pathlib import Path
import re
import tempfile
import time

from desktop_input import capture, click, window
from desktop_job import c, check, kernel, measure, user, wt
from desktop_scenario import native, official, out, run

bundle = '@deepseek-ai/dsh-experimental-plugin-market-bundle'


def selected(profile):
    manifest = profile / 'package.json'
    if not manifest.exists():
        return False
    return bundle in json.loads(manifest.read_bytes())['dsh']['profile']['bundles']


def disabled(profile):
    patch = profile / 'cordis.patch.yml'
    if not patch.exists():
        return False
    text = patch.read_text(encoding='utf8')
    return len(re.findall(r'\bid:\s*ui-settings\b', text)) == 1 and 'enabled: false' in text


def watch_publications(directory, result):
    # Watch only the two committed profile names. The Rust writer stages and
    # syncs each file before publishing it via a same-directory rename.
    kernel.CreateFileW.restype = wt.HANDLE
    handle = wt.HANDLE(kernel.CreateFileW(str(directory), 1, 7, None, 3, 0x02000000, None))
    try:
        if handle.value == wt.HANDLE(-1).value:
            raise c.WinError(c.get_last_error())
        data = c.create_string_buffer(16384)
        size = wt.DWORD()
        commits = []
        while True:
            check(kernel.ReadDirectoryChangesW(handle, data, len(data), False, 1,
                                               c.byref(size), None, None))
            if not size.value:
                raise RuntimeError('directory event overflow')
            index = 0
            while True:
                step, action, length = struct.unpack_from('<III', data, index)
                name = data[index+12:index+12+length].decode('utf-16-le')
                if name == 'finished':
                    result.set_result(commits)
                    return
                if action in (1, 5) and name in ('package.json', 'cordis.patch.yml'):
                    commits.append((time.monotonic(), name))
                if not step:
                    break
                index += step
    except Exception as error:
        result.set_exception(error)
    finally:
        if handle.value != wt.HANDLE(-1).value:
            kernel.CloseHandle(handle)


def monitor_profile(directory, operation):
    directory.mkdir(parents=True)
    result = Future()
    watcher = threading.Thread(target=watch_publications, args=(directory, result), daemon=True)
    watcher.start()
    try:
        product = operation()
    finally:
        (directory / 'finished').touch()
        watcher.join(timeout=3)
    origin = product['observation'].pop('origin')
    product['observation'] = product['observation']['actions']
    product['commits'] = [[round((t - origin) * 1000), file] for t, file in result.result(timeout=1)]
    return product


def exercise(pid, started, profile):
    seen = []

    def mark(action):
        seen.append([round(1000 * (time.monotonic() - started)), action])

    def tap(x, y, action):
        mark(action)
        click(window(pid), round(x * 1949 / 760), round(y * 1949 / 760))

    def wait(action, match):
        deadline = time.monotonic() + 15
        im = None
        while time.monotonic() < deadline:
            time.sleep(.12)
            hwnd = window(pid)
            if not hwnd:
                continue
            im = capture(hwnd)
            if im.size != (1949, 1394):
                continue
            im.thumbnail((760, 600))
            if match(im):
                im.save(out / f'rt04-panel-{action}.png')
                mark(action)
                time.sleep(.35)
                return
        if im:
            im.save(out / 'rt04-panel-failure.png')
        raise TimeoutError((action, seen))

    def blank(im):
        return im.getpixel((697, 343))[2] > 95 and im.getpixel((500, 330))[0] == 44

    def settings(im, enabled):
        # Both title lines must occupy the free space beside the fixed toggles.
        for top in (143, 194):
            ink = im.crop((252, top, 450, top + 30)).convert('L')
            if sum(v > 100 for v in ink.getdata()) < 180:
                return False
        return (im.getpixel((631, 159))[0] > 220 if enabled
                else im.getpixel((631, 159))[0] < 205 and disabled(profile))

    def plugin(im, enabled):
        ink = im.crop((385, 281, 460, 302)).convert('L')
        if sum(v > 100 for v in ink.getdata()) < 100:
            return False
        return selected(profile) == enabled and (im.getpixel((590, 298))[0] > 220) == enabled

    wait('blank', blank)
    tap(24, 517, 'open-settings')
    wait('settings-on', lambda im: settings(im, True))
    tap(637, 159, 'toggle-work-view')
    wait('settings-off', lambda im: settings(im, False))
    tap(641, 93, 'close-settings')
    wait('blank-after-settings', blank)
    tap(24, 517, 'reopen-settings')
    wait('persisted-off', lambda im: settings(im, False))
    tap(641, 93, 'dismiss-settings')
    wait('blank-again', blank)
    tap(43, 120, 'open-manager')
    wait('plugin-off', lambda im: plugin(im, False))
    tap(596, 298, 'enable-plugin')
    wait('plugin-on', lambda im: plugin(im, True))
    tap(43, 120, 'close-manager')
    wait('manager-closed', blank)
    tap(43, 120, 'reopen-manager')
    wait('persisted-on', lambda im: plugin(im, True))
    tap(596, 298, 'disable-plugin')
    wait('plugin-disabled', lambda im: plugin(im, False))
    tap(43, 120, 'dismiss-manager')
    wait('back-to-chat', blank)
    time.sleep(1)
    mark('quit')
    check(user.PostMessageW(window(pid), 0x10, 0, 0))
    return dict(origin=started, actions=seen)


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    home = root / 'native'
    profile = home / 'official-desktop/profiles/desktop'
    workspace = root / 'history workspace'
    workspace.mkdir()
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home),
               DSH_AGENTS_HOME=str(home / 'agents'))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG'):
        env.pop(key, None)
    product = monitor_profile(profile, lambda: measure(
        [native], env, workspace, lambda pid, start: exercise(pid, start, profile), classify=True))
    print(product['commits'], flush=True)
    timeline = {label: ms for ms, label in product['observation']}
    actions = [('toggle-work-view', 'close-settings', 'cordis.patch.yml'),
               ('enable-plugin', 'close-manager', 'package.json'),
               ('disable-plugin', 'dismiss-manager', 'package.json')]
    if len(product['commits']) != len(actions) or not all(
            timeline[start] <= t <= timeline[end] and target == file
            for (start, end, target), (t, file) in zip(actions, product['commits'])):
        raise RuntimeError('unexpected profile publications')
    intervals = [(timeline[a], timeline[b]) for a, b in [
        ('open-settings', 'reopen-settings'), ('reopen-settings', 'open-manager'),
        ('open-manager', 'reopen-manager'), ('reopen-manager', 'quit')]]
    if product['missingStarts'] or product['missingExits']:
        raise RuntimeError('incomplete product observations')
    live = {}
    for event in product['events'][1:-1]:
        ms, kind, pid, *details = event
        if kind == 'start':
            if details[1:] != ['node-executor']:
                raise RuntimeError(event)
            live[pid] = ms
        elif kind != 'exit' or not any(begin <= live[pid] <= ms < end for begin, end in intervals):
            raise RuntimeError(('executor crossed a page lifetime', event))
        else:
            del live[pid]
    if live:
        raise RuntimeError(live)
    reference = run(root, 'manage', 'original', None)
    for folder in (profile, root / 'original/profiles/desktop'):
        if not disabled(folder) or selected(folder):
            raise RuntimeError('unexpected saved state')
    report = dict(native=product, original=reference, bundle=bundle,
                  nativeSha256=hashlib.sha256(native.read_bytes()).hexdigest(),
                  originalSha256=hashlib.sha256(official.read_bytes()).hexdigest())
    (out / 'rt04-manage.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
