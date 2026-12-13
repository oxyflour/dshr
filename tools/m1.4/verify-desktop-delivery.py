"""Offline delivery audit against the original session reader, including restart."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from desktop_input import capture, click, window
from desktop_job import check, measure, user
from desktop_scenario import fixture, here, native, node, official, out, run
from desktop_schedule import SESSION, seed, state


def replay(home):
    return json.loads(subprocess.check_output(
        [official, here / 'desktop-delivery-replay.mjs', official.parent / 'resources', home / 'sessions'],
        env=node, timeout=30))


def settled(path):
    deadline = time.monotonic() + 24
    while time.monotonic() < deadline:
        task = state(path)
        if task['status'] != 'active':
            time.sleep(4)
            return state(path)
        time.sleep(.2)
    raise RuntimeError(state(path))


def verify(result, product):
    if (result['missingStarts'] or result['activeAtDrain'] or
            result['missingExits'] != ([] if product else result['confirmedAtDrain'])):
        raise RuntimeError('incomplete process observation')
    if product and any(e[1] != 'exit' and (e[1] != 'start' or e[4:] != ['node-executor'])
                       for e in result['events'][1:]):
        raise RuntimeError('unexpected product process')
    task = result['saved']
    last = task['lastDelivery']
    if (task['status'] != 'ended' or last['targetSessionId'] != SESSION or task['involvedSessionIds'] != [SESSION]
            or task['deliveryHistory']['records'] != [dict(last, prompt='Read report')]):
        raise RuntimeError('incorrect delivery receipt')
    history = result['history']
    writes = history['writes']
    if (history['endings'] != ['aborted'] or not last['messageId']
            or [w['type'] for w in writes] != ['agent/inbox/spliced', 'user/message']
            or any(w['id'] != last['messageId'] or not w['hasPrompt'] for w in writes)
            or writes[0]['textHash'] != writes[1]['textHash']
            or history['appended'].count('turn/start') != 1 or history['appended'].count('turn/end') != 1):
        raise RuntimeError('expected one reminder admitted and consumed in one turn')


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    # Both profiles point to a closed loopback port. Reach transport failure
    # without using a real account or a replacement model service.
    os.environ['DSHR_BENCHMARK_MODEL_KEY'] = 'offline-delivery-test'
    history = json.loads(subprocess.check_output(
        [official, fixture, official.parent / 'resources', root, '3', 'delivery'], env=node, timeout=30))
    del history['workspace']
    home = root / 'native'
    shutil.copytree(root / 'original/profiles', home / 'official-desktop/profiles')
    path = seed(home / 'official-desktop', due=True)
    original = seed(root / 'original', due=True)
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    report = dict(history=history, nativeSha256=hashlib.sha256(native.read_bytes()).hexdigest(),
                  originalSha256=hashlib.sha256(official.read_bytes()).hexdigest())

    def interact(pid, started):
        if name == 'native':
            settled(path)
        else:
            time.sleep(6)
        image = capture(window(pid))
        image.thumbnail((760, 600))
        image.save(out / f'rt04-delivery-{name}.png')
        if name == 'native':
            if image.getpixel((696, 503))[2] < 220 or min(image.getpixel((704, 503))) < 220:
                raise RuntimeError('stop control not visible')
            click(window(pid), round(704 * 1949 / 760), round(503 * 1949 / 760))
            time.sleep(2)
        check(user.PostMessageW(window(pid), 0x10, 0, 0))
        return round(1000 * (time.monotonic() - started))

    for name in ('native', 'restart'):
        result = measure([native], env, root / 'history workspace', interact, classify=True)
        report[name] = dict(result, saved=state(path), history=replay(home))
        print(name, report[name], flush=True)
        verify(report[name], True)
    reference = run(root, 'delivery', 'original', None)
    report['original'] = dict(reference, saved=state(original), history=replay(root / 'original'))
    print(report['original'], flush=True)
    verify(report['original'], False)
    reopened = run(root, 'delivery-restart', 'original', None)
    report['originalRestart'] = dict(reopened, saved=state(original), history=replay(root / 'original'))
    verify(report['originalRestart'], False)
    if report['native']['created'] < 2 or report['restart']['created'] != 1:
        raise RuntimeError('unexpected scheduler lifetime')
    if report['native']['history']['writes'][0]['textHash'] != report['original']['history']['writes'][0]['textHash']:
        raise RuntimeError('reminder text differs from release')
    for first, second in [('native', 'restart'), ('original', 'originalRestart')]:
        if (report[first]['saved'] != report[second]['saved'] or
                report[first]['history']['writes'] != report[second]['history']['writes']):
            raise RuntimeError('restart altered the receipt or scheduled messages')
    (out / 'rt04-delivery.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
