"""Compare permission changes in isolated blank profiles. Never submit a turn."""
import json
import time
import tempfile
from pathlib import Path

from desktop_input import capture, click, window
from desktop_job import user as u, check
from desktop_scenario import run, out


def native_menus(pid, started, restart=False):
    # Coordinates in the 760 px wide reference window. Each pair is the number
    # of bright pixels in the new and previous checkmark locations.
    time.sleep(4)
    h = window(pid)
    if not h or capture(h).size != (1949, 1394):
        raise RuntimeError('unexpected test window')
    actions = [(326, 342), (297, 294), (302, 343), (443, 287), (665, 342),
               (570, 293), (502, 269), (665, 342), (570, 293)]
    if restart:
        actions = [(665, 342), (570, 293)]
    checks = {}
    for step, (x, y) in enumerate(actions, 1):
        click(h, round(x * 1949 / 760), round(y * 1949 / 760))
        time.sleep(.65)
        if restart:
            if step == 1:
                continue
            step = 10
        if step not in (1, 3, 6, 9, 10):
            continue
        im = capture(h)
        im.thumbnail((760, 600))
        im.save(out / f'rt04-menu-{step}.png')
        column, rows = (397, (293, 316)) if step < 6 else (662, (269, 293))
        counts = []
        for row in rows:
            box = (column - 5, row - 5, column + 5, row + 5)
            counts.append(sum(v > 130 for v in im.crop(box).convert('L').getdata()))
        if [count >= 6 for count in counts] != [step in (3, 9, 10), step in (1, 6)]:
            raise RuntimeError((step, counts))
        checks[step] = counts
    check(u.PostMessageW(h, 0x10, 0, 0))
    return checks


with tempfile.TemporaryDirectory() as scratch:
    report = {engine: run(Path(scratch), 'menus', engine, native_menus)
              for engine in ('native', 'original')}
    preference = Path(scratch) / 'native' / 'default-model.json'
    before = preference.stat()
    report['preference'] = json.loads(preference.read_bytes())
    report['restart'] = run(Path(scratch), 'menus', 'native',
                            lambda pid, start: native_menus(pid, start, True))
    after = preference.stat()
    if (before.st_ino, before.st_mtime_ns) != (after.st_ino, after.st_mtime_ns):
        raise RuntimeError('opening the menu rewrote the preference')
    (out / 'rt04-menus.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
