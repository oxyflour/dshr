"""Offline delivery audit against the original session reader, including restart."""
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import socket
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


def verify_processes(result, product):
    if (result['missingStarts'] or result['activeAtDrain'] or
            result['missingExits'] != ([] if product else result['confirmedAtDrain'])):
        raise RuntimeError('incomplete process observation')
    if product and any(e[1] != 'exit' and (e[1] != 'start' or e[4:] != ['node-executor'])
                       for e in result['events'][1:]):
        raise RuntimeError('unexpected product process')


def verify(result, product, ending):
    verify_processes(result, product)
    task = result['saved']
    last = task['lastDelivery']
    if (task['status'] != 'ended' or last['targetSessionId'] != SESSION or task['involvedSessionIds'] != [SESSION]
            or task['deliveryHistory']['records'] != [dict(last, prompt='Read report')]):
        raise RuntimeError('incorrect delivery receipt')
    history = result['history']
    writes = history['writes']
    if ending == 'error' and (history['errorCodes'] != ['MISSING_CREDENTIAL']
                              or history['appended'].count('assistant/attempt') != 1
                              or 'llm/retry' in history['appended']):
        raise RuntimeError('missing credential must fail on the first attempt')
    if (history['endings'] != [ending] or not last['messageId']
            or [w['type'] for w in writes] != ['agent/inbox/spliced', 'user/message']
            or any(w['id'] != last['messageId'] or not w['hasPrompt'] for w in writes)
            or writes[0]['textHash'] != writes[1]['textHash']
            or history['appended'].count('turn/start') != 1 or history['appended'].count('turn/end') != 1):
        raise RuntimeError('expected one reminder admitted and consumed in one turn')


def check_manual(root, env):
    home = root / 'manual'
    shutil.copytree(root / 'native', home)
    settings = dict(env, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))

    def interact(pid, started):
        time.sleep(5)
        hwnd = window(pid)
        click(hwnd, round(280 * 1949 / 760), round(451 * 1949 / 760))
        time.sleep(.5)
        for char in 'manual credential check':
            check(user.PostMessageW(hwnd, 0x102, ord(char), 1))
        time.sleep(.7)
        before = capture(hwnd)
        before.thumbnail((760, 600))
        if before.getpixel((696, 503))[2] < 220:
            raise RuntimeError('send control not active')
        sent = round(1000 * (time.monotonic() - started))
        click(hwnd, round(702 * 1949 / 760), round(502 * 1949 / 760))
        time.sleep(4)
        after = capture(hwnd)
        after.thumbnail((760, 600))
        after.save(out / 'rt04-delivery-manual.png')
        # Exclude the blinking caret. The credential diagnostic is above the input.
        draft = (230, 442, 332, 458)
        if (before.crop(draft).tobytes() != after.crop(draft).tobytes()
                or sum(v > 105 for v in after.crop((223, 406, 600, 418)).convert('L').getdata()) < 160):
            raise RuntimeError('draft lost or diagnostic absent')
        check(user.PostMessageW(hwnd, 0x10, 0, 0))
        return dict(sent=sent, draftPreserved=True)

    result = measure([native], settings, root / 'history workspace', interact, classify=True)
    verify_processes(result, True)
    result['history'] = replay(home)
    if result['history']['appended'] or any(
            e[0] < result['observation']['sent'] for e in result['events'][1:] if e[1] == 'start'):
        raise RuntimeError('manual preflight changed history or started a child before submit')
    return result


def exercise(tmp, ending, observer):
    root = Path(tmp)
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    # Only the cancellation case reaches a closed loopback port.
    if ending == 'aborted':
        os.environ['DSHR_BENCHMARK_MODEL_KEY'] = 'offline-delivery-test'
    history = json.loads(subprocess.check_output(
        [official, fixture, official.parent / 'resources', root, '3', 'delivery'], env=node, timeout=30))
    del history['workspace']
    if ending == 'error':
        # Observe any attempted connection. Never accept or simulate a provider.
        observer.bind(('127.0.0.1', 0))
        observer.listen()
        patch = root / 'original/profiles/desktop/cordis.patch.yml'
        config = json.loads(patch.read_bytes())
        config[0]['config']['baseURL'] = f'http://127.0.0.1:{observer.getsockname()[1]}'
        patch.write_text(json.dumps(config), encoding='utf8')
    home = root / 'native'
    shutil.copytree(root / 'original/profiles', home / 'official-desktop/profiles')
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    report = dict(history=history, nativeSha256=hashlib.sha256(native.read_bytes()).hexdigest(),
                  originalSha256=hashlib.sha256(official.read_bytes()).hexdigest())

    if ending == 'error':
        report['manual'] = check_manual(root, env)
    path = seed(home / 'official-desktop', due=True)
    original = seed(root / 'original', due=True)

    def interact(pid, started):
        if name == 'native':
            settled(path)
        else:
            time.sleep(6)
        image = capture(window(pid))
        image.thumbnail((760, 600))
        image.save(out / f'rt04-delivery-{ending}-{name}.png')
        if name == 'native' and ending == 'aborted':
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
        verify(report[name], True, ending)
    scenario = 'delivery' if ending == 'aborted' else 'delivery-missing'
    reference = run(root, scenario, 'original', None)
    report['original'] = dict(reference, saved=state(original), history=replay(root / 'original'))
    print(report['original'], flush=True)
    verify(report['original'], False, ending)
    reopened = run(root, 'delivery-restart', 'original', None)
    report['originalRestart'] = dict(reopened, saved=state(original), history=replay(root / 'original'))
    verify(report['originalRestart'], False, ending)
    if report['native']['created'] < 2 or report['restart']['created'] != 1:
        raise RuntimeError('unexpected scheduler lifetime')
    if report['native']['history']['writes'][0]['textHash'] != report['original']['history']['writes'][0]['textHash']:
        raise RuntimeError('reminder text differs from release')
    for first, second in [('native', 'restart'), ('original', 'originalRestart')]:
        if (report[first]['saved'] != report[second]['saved'] or
                report[first]['history']['writes'] != report[second]['history']['writes']):
            raise RuntimeError('restart altered the receipt or scheduled messages')
    if ending == 'error':
        if select.select([observer], [], [], 0)[0]:
            raise RuntimeError('missing credentials reached model transport')
        report['modelEndpointContacted'] = False
    return report


for outcome, filename in [('error', 'rt04-credential'), ('aborted', 'rt04-delivery')]:
    with tempfile.TemporaryDirectory() as scratch, socket.socket() as observer:
        report = exercise(scratch, outcome, observer)
        (out / f'{filename}.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
