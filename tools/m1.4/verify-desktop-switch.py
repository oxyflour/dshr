"""Switch two real persisted histories and inspect trajectory in each desktop."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_input import capture, click, window
from desktop_job import check, user
from desktop_scenario import run, here, official, native, out, fixture, node


def fingerprint(im, box):
    pixels = im.crop(box).convert('L').point(lambda x: 255 if x > 160 else 0)
    return hashlib.sha256(pixels.tobytes()).hexdigest()[:18]


def conversation_matches(im, state):
    # GPUI can round the final bottom margin differently while loading history.
    # Allow a vertical translation, but require the same offset for both masks.
    for dy in range(-32, 33):
        if fingerprint(im, (1380, 473 + dy, 1750, 598 + dy)) == state[0]:
            if fingerprint(im, (700, 800 + dy, 1480, 891 + dy)) == state[1]:
                return True
    return False


def inspect(pid, started):
    observed = []
    # Masks of question, reply and trajectory captured on the same 175% DPI
    # reference machine. The sessions intentionally share message IDs.
    short = ('d72ec0f4cdad0cf49a', 'b48c53b6b99fad1131')
    long = ('b5c1196dc61cf3c9cf', 'b89e91c34a597ad052')

    def wait_for(state):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            time.sleep(.08)
            h = window(pid)
            if not h:
                continue
            im = capture(h)
            if im.size != (1949, 1394):
                continue
            if state == 'trajectory':
                if fingerprint(im, (530, 214, 900, 270)) != 'a62e183315ad9a34e9':
                    continue
                if sum(v > 190 for v in im.crop((690, 370, 1620, 1010)).convert('L').getdata()) < 12000:
                    continue
            elif not conversation_matches(im, state):
                continue
            observed.append(3 if state == short else 1000 if state == long else state)
            im.save(out / f'rt04-switch-{len(observed)}.png')
            return h
        if h:
            im.save(out / 'rt04-switch-full.png')
            im.thumbnail((760, 600))
            im.save(out / 'rt04-switch-timeout.png')
        raise TimeoutError((state, observed))

    h = wait_for(short)

    def tap(x, y):
        click(h, round(x * 1949 / 760), round(y * 1949 / 760))

    tap(53, 269)
    wait_for(long)
    tap(305, 62)
    wait_for('trajectory')
    time.sleep(1.2)
    settled = capture(h)
    settled.save(out / 'rt04-switch-trajectory.png')
    # Require the last question after the virtualizer receives its geometry.
    # A populated initial table can still disappear on the subsequent layout.
    if not any(fingerprint(settled, (690, y, 943, y + 46)) == 'd678101542fb81f66e'
               for y in range(355, 1040)):
        raise RuntimeError('last turn missing from settled trajectory')
    observed.append({'trajectoryVisible': 1000})
    tap(323, 62)
    wait_for(long)
    tap(58, 246)
    wait_for(short)
    # Switch back as soon as the sidebar acknowledges the long session.
    tap(53, 269)
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        time.sleep(.025)
        frame = capture(h)
        if frame.getpixel((300, 690)) == (58, 54, 53):
            break
    else:
        raise TimeoutError('second session not selected')
    frame.save(out / 'rt04-fast.png')
    tap(58, 246)
    observed.append({'longReadyAtSwitch': conversation_matches(frame, long)})
    wait_for(short)
    samples = 0
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        time.sleep(.08)
        frame = capture(h)
        if frame.getpixel((300, 633)) != (58, 54, 53) or not conversation_matches(frame, short):
            frame.save(out / 'rt04-stale.png')
            raise RuntimeError('unexpected frame after returning to the short session')
        samples += 1
    observed.append({'stableShortFrames': samples})
    check(user.PostMessageW(h, 0x10, 0, 0))
    return observed


def sessions(root):
    return {p.parent.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob('*.jsonl.zstd')}


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    release = json.loads(subprocess.check_output(
        [official, fixture, official.parent / 'resources', root, '1000'], env=node))
    del release['workspace']
    subprocess.run([official, here / 'desktop-switch-history.mjs', official.parent / 'resources', root],
                   env=node, check=True)
    before = sessions(root / 'native')
    if len(before) != 2 or before != sessions(root / 'original'):
        raise RuntimeError('unequal session inputs')
    report = dict(release=release, sha256=hashlib.sha256(native.read_bytes()).hexdigest(),
                  sessions=before)
    for engine in ('native', 'original'):
        result = run(root, 'switch', engine, inspect)
        after = sessions(root / engine)
        result['historyUnchanged'] = before == after
        result['addedFiles'] = len(after.keys() - before.keys())
        result['changedFiles'] = [name for name in before if before[name] != after.get(name)]
        result['replay'] = json.loads(subprocess.check_output(
            [official, here / 'desktop-switch-replay.mjs', official.parent / 'resources',
             root / engine / 'sessions'], env=node))
        if engine == 'native' and not result['historyUnchanged']:
            raise RuntimeError('viewing sessions modified history')
        report[engine] = result
    (out / 'rt04-switch.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
