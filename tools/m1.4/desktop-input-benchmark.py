"""Windows x64, CPython 3.12 + Pillow. Isolated locked Desktop comparison.
Native hit targets are calibrated to the development machine's dark theme and DPI.
Never send global input. Fail closed if the expected empty composer isn't visible.
"""
import hashlib
import json
import time
import tempfile
import subprocess
from pathlib import Path

from desktop_input import capture, click, window
from desktop_job import user as u, check
from desktop_scenario import run, native, official, fixture, node, out


def latest_reply(im):
    # Binarized glyphs of the actual question and response, captured after layout
    # settled. A visible composer over loading placeholders is insufficient.
    regions = (
        ((1382, 512, 1640, 565), 'aa79118e1d2e6c43030ca2ad8b6b69c0b1c7eee3254a5132943ca0b4e957ce90'),
        ((540, 980, 1110, 1020), 'b71e4e9a2e29606dab9afe7bd1e68ae70e022747b6205bc686ad873f07d1e730'),
    )

    def matches(box, expected, offset):
        x, y, right, bottom = box
        mask = im.crop((x, y + offset, right, bottom + offset)).convert('L').point(lambda v: 255 if v > 190 else 0)
        return hashlib.sha256(mask.tobytes()).hexdigest() == expected

    # Both text regions move together with the bottom of the conversation.
    return any(all(matches(box, expected, dy) for box, expected in regions) for dy in (-18, 0))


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
                row = run(root, scenario, engine, lambda pid, start: native_input(pid, start, scenario))
                row['inputMs'] = row.pop('observation')
                print(scenario, index, engine, row['inputMs'], row['treePeakSampledBytes'], flush=True)
                report['runs'].append(dict(row, scenario=scenario, engine=engine, launch=index))
                (out / 'rt04-input.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
            engines.reverse()
