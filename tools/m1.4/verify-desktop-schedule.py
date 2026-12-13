"""Compare pause and persistence with a future one-shot task in isolated homes."""
import _winapi
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from PIL import Image, ImageChops, ImageStat

from desktop_input import capture, click, window
from desktop_job import c, check, kernel, measure, node_role, user, wt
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


def stop_executor(job, root_pid):
    # Only the sole child of this private Job can be a fault target.
    members = (c.c_size_t * 8)()
    check(kernel.QueryInformationJobObject(job, 3, members, c.sizeof(members), None))
    counts = (wt.DWORD * 2).from_buffer(members)
    pids = set(members[8 // c.sizeof(c.c_size_t):][:counts[1]])
    if list(counts) != [2, 2] or root_pid not in pids:
        raise RuntimeError(('unexpected Job membership', pids))
    pid, = pids - {root_pid}
    handle = check(kernel.OpenProcess(0x00101001, False, pid))  # wait, query, terminate
    try:
        member = wt.BOOL()
        check(kernel.IsProcessInJob(wt.HANDLE(handle), job, c.byref(member)))
        if not member.value or node_role(handle) != 'node-executor':
            raise RuntimeError('unexpected child identity')
        _winapi.TerminateProcess(handle, 77)
        if _winapi.WaitForSingleObject(handle, 3000) or _winapi.GetExitCodeProcess(handle) != 77:
            raise RuntimeError('executor did not exit')
        return pid
    finally:
        _winapi.CloseHandle(handle)


def recovery(root, env, path, repeat):
    def interact(pid, started, job):
        killed = []
        time.sleep(5)
        before = state(path)
        if before['status'] != 'active':
            raise RuntimeError(before)
        for _ in range(2 if repeat else 1):
            victim = stop_executor(job, pid)
            killed.append([round((time.monotonic() - started) * 1000), victim])
            time.sleep(5)
            if state(path) != before:
                raise RuntimeError('task changed during recovery')
        if repeat:
            frame = capture(window(pid))
            frame.thumbnail((760, 600))
            frame.save(out / 'rt04-repeated-loss.png')
            if sum(v > 105 for v in frame.crop((222, 405, 436, 418)).convert('L').getdata()) < 100:
                raise RuntimeError('missing failure message above composer')
            check(user.PostMessageW(window(pid), 0x10, 0, 0))
            actions = []
        else:
            actions = exercise(pid, started, path, False)
        return dict(killed=killed, actions=actions)

    result = measure([native], env, root / 'history workspace', interact, classify=True, pass_job=True)
    print(result, flush=True)
    events = result['events']
    if (result['missingExits'] or result['missingStarts'] or result['activeAtDrain']
            or [e[1] for e in events] != ['start', 'start', 'exit', 'start', 'exit', 'exit']
            or any(events[i][4:] != ['node-executor'] for i in (1, 3))
            or [e[2] for e in events] != [events[i][2] for i in (0, 1, 1, 3, 3, 0)]
            or [pid for _, pid in result['observation']['killed']] !=
               [events[i][2] for i in ((1, 3) if repeat else (1,))]):
        raise RuntimeError('unexpected recovery sequence')
    if not repeat and (events[3][0] >= result['observation']['actions'][0][0] or state(path)['status'] != 'paused'):
        raise RuntimeError('subscription not restored before user interaction')
    return dict(result, saved=state(path))


def inactive_loss(root, env, path):
    before = state(path)
    if before['status'] != 'paused':
        raise RuntimeError(before)

    def interact(pid, started, job):
        time.sleep(5)
        opened = round(1000 * (time.monotonic() - started))
        click(window(pid), round(61 * 1949 / 760), round(143 * 1949 / 760))
        time.sleep(1.3)
        victim = stop_executor(job, pid)
        time.sleep(5)
        check(user.PostMessageW(window(pid), 0x10, 0, 0))
        return dict(opened=opened, killed=victim)

    result = measure([native], env, root / 'history workspace', interact, classify=True, pass_job=True)
    print(result, flush=True)
    events = result['events']
    if (result['missingExits'] or result['missingStarts'] or result['activeAtDrain']
            or [e[1] for e in events] != ['start', 'start', 'exit', 'exit']
            or events[1][4:] != ['node-executor'] or events[1][0] < result['observation']['opened']
            or events[1][2] != result['observation']['killed'] or state(path) != before):
        raise RuntimeError('inactive task restarted or changed')
    return dict(result, saved=state(path))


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

    report['inactive'] = inactive_loss(root, env, path)
    for name, repeat in [('recovery', False), ('repeat', True)]:
        isolated = root / name
        isolated.mkdir()
        subprocess.run([official, fixture, official.parent / 'resources', isolated, '3'],
                       env=node, check=True, stdout=subprocess.DEVNULL, timeout=30)
        home = isolated / 'native'
        path = seed(home / 'official-desktop')
        env.update(DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
        report[name] = recovery(isolated, env, path, repeat)
    (out / 'rt04-recovery.json').write_text(json.dumps(
        {k: report[k] for k in ('nativeSha256', 'originalSha256', 'recovery', 'repeat', 'inactive')},
        ensure_ascii=False, indent=2), encoding='utf8')
