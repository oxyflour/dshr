"""Compare pause and persistence with a future one-shot task in isolated homes."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image, ImageChops, ImageStat

from desktop_input import capture, click, window
from desktop_job import measure, check, user
from desktop_scenario import fixture, native, node, official, out, run

SESSION = 'desktop-history-benchmark'


def seed(base):
    path = base / 'storages/schedule.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    task = dict(record=dict(id='rt04-timer', kind='after', title='Inspect report',
                            prompt='Read report', afterSeconds=60, scheduledAt='2099-01-01T00:00:00.000Z'),
                involvedSessionIds=[SESSION], status='active', target=dict(kind='session', sessionId=SESSION),
                createdAt='2026-01-01T00:00:00.000Z', updatedAt='2026-01-01T00:00:00.000Z')
    path.write_text(json.dumps({'unit': dict(name='schedule', version=2), 'global': None,
                                'tables': {'tasks': {'rt04-timer': task}}}),
                    encoding='utf8')
    return path


def state(path):
    tasks = json.loads(path.read_bytes())['tables']['tasks']
    if list(tasks) != ['rt04-timer']:
        raise RuntimeError(tasks)
    return tasks['rt04-timer']


def exercise(pid, started, path, restart):
    seen = []

    def mark(label):
        seen.append([round(1000 * (time.monotonic() - started)), label])

    def tap(x, y, label):
        mark(label)
        click(window(pid), round(x * 1949 / 760), round(y * 1949 / 760))
        time.sleep(1)

    def verify(label, rect):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            im = capture(window(pid))
            if im.size != (1949, 1394):
                raise RuntimeError(im.size)
            im.thumbnail((760, 600))
            if sum(v > 105 for v in im.crop(rect).convert('L').getdata()) > 50:
                im.save(out / f'rt04-schedule-{label}.png')
                mark(label)
                return
            time.sleep(.2)
        im.save(out / 'rt04-schedule-failure.png')
        raise RuntimeError(label)

    time.sleep(6)
    capture(window(pid)).save(out / f'rt04-before-{restart}.png')
    tap(61, 143, 'open')
    if restart:
        tap(268, 115, 'paused-filter')
        verify('reopened', (220, 176, 293, 191))
    else:
        verify('active', (220, 176, 293, 191))
        tap(293, 180, 'select')
        verify('detail', (493, 96, 590, 115))
        tap(702, 62, 'pause')
        verify('empty-active-list', (309, 237, 373, 277))
        if state(path)['status'] != 'paused':
            raise RuntimeError(state(path))
        tap(268, 115, 'paused-filter')
        verify('paused', (220, 176, 293, 191))
    mark('quit')
    check(user.PostMessageW(window(pid), 0x10, 0, 0))
    return seen


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    history = json.loads(subprocess.check_output(
        [official, fixture, official.parent / 'resources', root, '3'], env=node, timeout=30))
    del history['workspace']
    home = root / 'native'
    path = seed(home / 'official-desktop')
    original = seed(root / 'original')
    before = state(path)
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        env.pop(key, None)
    report = dict(history=history, nativeSha256=hashlib.sha256(native.read_bytes()).hexdigest(),
                  originalSha256=hashlib.sha256(official.read_bytes()).hexdigest())
    for restart in (False, True):
        result = measure([native], env, root / 'history workspace',
                         lambda pid, start: exercise(pid, start, path, restart), classify=True)
        print(result, flush=True)
        opened = result['observation'][0][0]
        children = [e for e in result['events'][1:] if e[1] == 'start']
        if (result['missingExits'] or result['missingStarts'] or result['activeAtDrain']
                or any(e[1] not in ('start', 'exit') for e in result['events'])
                or not children or any(e[4:] != ['node-executor'] for e in children)
                or any(e[0] < opened for e in children) != (not restart)):
            raise RuntimeError(result)
        saved = state(path)
        if restart and saved != report['native']['saved']:
            raise RuntimeError('reopen mutated task')
        report['restart' if restart else 'native'] = dict(result, saved=saved)
    def title(label):
        with Image.open(out / f'rt04-schedule-{label}.png') as frame:
            return frame.crop((221, 177, 293, 190)).convert('L')

    if ImageStat.Stat(ImageChops.difference(title('active'), title('reopened'))).mean[0] > 5:
        raise RuntimeError('title changed after restart')
    report['original'] = run(root, 'schedule', 'original', None)
    reference = report['original']
    if (reference['missingExits'] != reference['confirmedAtDrain']
            or reference['missingStarts'] or reference['activeAtDrain']):
        raise RuntimeError(reference)
    reference['saved'] = state(original)
    for task in (state(original), state(path)):
        if task['status'] != 'paused' or any(task[k] != before[k] for k in ('record', 'target', 'involvedSessionIds')):
            raise RuntimeError(task)
    (out / 'rt04-schedule.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
