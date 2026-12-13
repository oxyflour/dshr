"""Exercise the shipped desktop's primary window ownership on Windows."""
import _winapi
import hashlib
import json
import os
from pathlib import Path
import concurrent.futures
import threading
import tempfile
import time

from desktop_input import capture, click, window
from desktop_job import check, measure, user, wt
from desktop_scenario import native, official, out, run


def eventually(predicate, description):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(.04)
    raise TimeoutError(description)


def close(h):
    check(user.PostMessageW(h, 0x10, 0, 0))


def launch(home, interact, *args, **options):
    env = dict(os.environ, DSHR_DESKTOP_HOME=str(home), DSH_HOME=str(home))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG'):
        env.pop(key, None)
    result = measure([native, *args], env, home.parent, interact, **options)
    if result['created'] != 1 or result['missingExits'] or result['missingStarts']:
        raise RuntimeError(result)
    return result


def open_and_close(pid, started):
    h = eventually(lambda: window(pid), 'expected independent window')
    eventually(lambda: composer(h, False), 'independent composer')
    close(h)
    return 'blank composer visible'


def duplicate(pid, started):
    # measure also requires exit code zero and complete Job drain.
    return 'repeat launch'


def composer(h, filled):
    im = capture(h)
    if im.size != (1949, 1394):
        return None
    white = sum(v > 190 for v in im.crop((580, 709, 810, 779)).convert('L').getdata())
    blue = im.getpixel((1787, 880))[2]
    if (filled and white > 500 and blue > 220) or (not filled and blue == 130):
        return im.crop((590, 720, 780, 767)).convert('L').tobytes()


def exercise(pid, started):
    h = eventually(lambda: window(pid), 'missing owner')
    eventually(lambda: composer(h, False), 'blank composer')
    click(h, 790, 744)
    time.sleep(.15)
    for char in 'WWWWWWWW':
        check(user.PostMessageW(h, 0x102, ord(char), 1))
    draft = eventually(lambda: composer(h, True), 'draft not visible')
    for name, args in [('doubleClick', []), ('profile', ['--profile', 'desktop'])]:
        user.ShowWindowAsync(wt.HWND(h), 6)
        eventually(lambda: user.IsIconic(wt.HWND(h)), 'minimize')
        report[name] = launch(home, duplicate, *args)
        eventually(lambda: not user.IsIconic(wt.HWND(h)), 'existing window not restored')
        if window(pid) != h:
            raise RuntimeError('owner changed')
        eventually(lambda: composer(h, True) == draft, 'draft changed')
    report['otherHome'] = launch(home.parent / 'other', open_and_close)
    eventually(lambda: composer(h, True) == draft, 'independent window disturbed draft')
    close(h)
    return 'same HWND and draft after both restores and independent launch'


def compare_original(pid, args, env, workspace):
    h = eventually(lambda: window(pid), 'missing original owner')
    user.ShowWindowAsync(wt.HWND(h), 6)
    eventually(lambda: user.IsIconic(wt.HWND(h)), 'minimize original')
    repeat = measure(args, env, workspace, duplicate)
    eventually(lambda: not user.IsIconic(wt.HWND(h)), 'original owner not restored')
    if window(pid) != h:
        raise RuntimeError('original window replaced')
    return dict(restoredSameWindow=True, repeat=repeat)


report = {'sha256': hashlib.sha256(native.read_bytes()).hexdigest(),
          'originalSha256': hashlib.sha256(official.read_bytes()).hexdigest()}
with tempfile.TemporaryDirectory() as scratch:
    home = Path(scratch) / 'owner'
    report['owner'] = launch(home, exercise)
    report['reopen'] = launch(home, open_and_close)

    # Deliberately terminate only a process created by this test. Two launches
    # race for a fresh home. Exactly one must exit without becoming a writer.
    race = Path(scratch) / 'race'
    barrier = threading.Barrier(2)
    duplicate_done = threading.Event()

    def compete(pid, started, process):
        # The losing Job drains without opening a window. Keep the owner
        # alive until that exit is confirmed and its own composer is ready.
        h = eventually(lambda: window(pid) or _winapi.WaitForSingleObject(process, 0) == 0, 'no primary window or duplicate exit')
        if h is True:
            return 'duplicate'
        eventually(lambda: composer(h, False), 'primary composer')
        if not duplicate_done.wait(10):
            raise RuntimeError('multiple owners')
        return 'owner'

    def contender():
        result = launch(race, compete, start_barrier=barrier, crash_owner=True)
        if result['observation'] == 'duplicate':
            duplicate_done.set()
        return result

    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        contenders = [pool.submit(contender) for _ in range(2)]
        report['race'] = [f.result() for f in contenders]
    if sorted(r['observation'] for r in report['race']) != ['duplicate', 'owner']:
        raise RuntimeError(report['race'])
    report['afterCrash'] = launch(race, open_and_close)
    report['original'] = run(Path(scratch), 'blank', 'original', None,
                             after_input=compare_original)
(out / 'rt04-owner.json').write_text(json.dumps(report, indent=2), encoding='utf8')
