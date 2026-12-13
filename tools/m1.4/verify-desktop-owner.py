"""Exercise the shipped desktop's primary window ownership on Windows."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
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


def launch(home, interact, *args):
    env = dict(os.environ, DSHR_DESKTOP_HOME=str(home), DSH_HOME=str(home))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG'):
        env.pop(key, None)
    result = measure([native, *args], env, home.parent, interact)
    if result['created'] != 1 or result['missingExits'] or result['missingStarts']:
        raise RuntimeError(result)
    return result


def open_and_close(pid, started):
    h = eventually(lambda: window(pid), 'expected independent window')
    close(h)
    return 'window opened'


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
    env = dict(os.environ, DSHR_DESKTOP_HOME=str(race), DSH_HOME=str(race))
    procs = []
    try:
        for _ in range(2):
            procs.append(subprocess.Popen([native], env=env, cwd=scratch))
        loser = eventually(lambda: next((p for p in procs if p.poll() is not None), None),
                           'both processes stayed alive')
        owner = next(p for p in procs if p != loser)
        eventually(lambda: window(owner.pid), 'no race winner')
        if loser.returncode != 0:
            raise RuntimeError('duplicate launch failed')
        owner.kill()
        owner.wait(10)
        report['race'] = dict(owner=owner.pid, duplicate=loser.pid, duplicateExit=loser.returncode,
                              forcedExit=owner.returncode)
    finally:
        for p in procs:
            if p.poll() is None:
                p.kill()
                p.wait(10)
    report['afterCrash'] = launch(race, open_and_close)
    report['original'] = run(Path(scratch), 'blank', 'original', None,
                             after_input=compare_original)
(out / 'rt04-owner.json').write_text(json.dumps(report, indent=2), encoding='utf8')
