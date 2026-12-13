"""Require single-process restoration of a visible fenced code block."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_input import capture, window
from desktop_job import check, measure, user
from desktop_scenario import fixture, native, node, official, out


def exercise(pid, started):
    time.sleep(7)
    hwnd = window(pid)
    image = capture(hwnd)
    image.thumbnail((760, 600))
    image.save(out / 'rt04-syntax.png')
    check(user.PostMessageW(hwnd, 0x10, 0, 0))
    # Locked dark theme, 760px thumbnail. Check the code itself, excluding
    # the toolbar, user emoji and controls outside the fence.
    pixels = list(image.convert('RGB').crop((217, 367, 450, 389)).getdata())
    counts = dict(keys=sum(r > g + 30 and r > b + 15 for r, g, b in pixels),
                  string=sum(g > r + 20 and g > b + 12 for r, g, b in pixels),
                  constants=sum(b > r + 40 and b > g + 15 for r, g, b in pixels))
    if min(counts.values()) < 10:
        raise RuntimeError(f'Expected highlighted JSON in restored history: {counts}')
    return counts


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    home = root / 'native'
    meta = json.loads(subprocess.check_output(
        [official, fixture, official.parent / 'resources', root, '3', 'syntax'], env=node, timeout=30))
    del meta['workspace']
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        env.pop(key, None)
    result = measure([native], env, root / 'history workspace', exercise, classify=True)
    report = dict(history=meta, nativeSha256=hashlib.sha256(native.read_bytes()).hexdigest(), native=result)
    (out / 'rt04-syntax.json').write_text(json.dumps(report, indent=2), encoding='utf8')
    if result['created'] != 1 or result['missingStarts'] or result['missingExits']:
        raise RuntimeError(result['events'])
