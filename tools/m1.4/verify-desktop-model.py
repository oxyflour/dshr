"""Exercise a real CPU model over the existing Messages provider transport."""
from contextlib import contextmanager
import hashlib
import json
import os
import re
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import tempfile
import time
import urllib.request

from desktop_input import capture, click, window
from desktop_job import check, measure, user
from desktop_scenario import fixture, here, native, node, official, out, run
from desktop_schedule import seed, state

resources = official.parent / 'resources'
local = out / 'rt04-local'
model = local / 'model.gguf'
server = local / 'llama/llama-server.exe'
log = local / 'server.log'


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


@contextmanager
def inference():
    if (digest(model) != '9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031'
            or digest(server) != '8f3d4c007ce18d85ceb1258030510c4270a4a6d4cc6273a29ac348d4a580f9a9'):
        raise RuntimeError('unexpected model or inference server')
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = listener.getsockname()[1]
    endpoint = f'http://127.0.0.1:{port}'
    key = secrets.token_hex(24)
    env = {k: v for k, v in os.environ.items() if not k.startswith('LLAMA_')}
    with log.open('wb') as output:
        proc = subprocess.Popen([server, '-m', model, '--host', '127.0.0.1', '--port', str(port),
                                 '--no-webui', '--reasoning', 'off', '-np', '1', '-c', '32768',
                                 '--temp', '0', '--seed', '42', '--api-key', key],
                                env=env, cwd=server.parent, stdout=output, stderr=subprocess.STDOUT)
        try:
            for _ in range(120):
                if proc.poll() is not None:
                    raise RuntimeError('server startup failed')
                try:
                    with urllib.request.urlopen(endpoint + '/health', timeout=1) as response:
                        if json.load(response)['status'] == 'ok':
                            break
                except OSError:
                    time.sleep(.25)
            else:
                raise TimeoutError('model load')
            os.environ['DSHR_BENCHMARK_MODEL_KEY'] = key
            yield endpoint
        finally:
            os.environ.pop('DSHR_BENCHMARK_MODEL_KEY', None)
            proc.terminate()
            proc.wait(10)


def prepare(root, endpoint, kind):
    meta = json.loads(subprocess.check_output(
        [official, fixture, resources, root, '3', kind], env=node, timeout=30))
    del meta['workspace']
    original = root / 'original'
    home = root / 'native'
    patch = original / 'profiles/desktop/cordis.patch.yml'
    config = json.loads(patch.read_bytes())
    config[0]['config']['baseURL'] = endpoint
    patch.write_text(json.dumps(config), encoding='utf8')
    shutil.copytree(original / 'profiles', home / 'official-desktop/profiles')
    report = dict(history=meta, nativeSha256=digest(native), originalSha256=digest(official),
                  modelSha256=digest(model), serverSha256=digest(server), serverVersion='b13171')
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home),
               DSH_AGENTS_HOME=str(home / 'agents'))
    return home, env, report


def exercise(root, endpoint):
    home, env, report = prepare(root, endpoint, 'delivery')
    original = root / 'original'
    report['promptKind'] = 'arithmetic'
    prompt = 'Reply with just the result of 137 + 5. Do not use tools.'
    for name in ('native', 'original'):
        product = name == 'native'
        path = seed(home / 'official-desktop' if product else original, due=True)
        data = json.loads(path.read_bytes())
        data['tables']['tasks']['rt04-timer']['record']['prompt'] = prompt
        path.write_text(json.dumps(data), encoding='utf8')

        def interact(pid, *args):
            if restart:
                time.sleep(5)
            else:
                for _ in range(600):
                    if b'stop processing:' in log.read_bytes()[offset:] and state(path)['status'] == 'ended':
                        time.sleep(3)
                        break
                    time.sleep(.5)
                else:
                    raise TimeoutError('inference did not finish')
            image = capture(window(pid))
            image.thumbnail((760, 600))
            image.save(out / f'rt04-model-{label}.png')
            if product:
                check(user.PostMessageW(window(pid), 0x10, 0, 0))
            return state(path)['status']

        for restart in (False, True):
            offset = log.stat().st_size
            label = name + ('Restart' if restart else '')
            if product:
                result = measure([native], env, root / 'history workspace', interact, classify=True)
            else:
                result = run(root, 'delivery-restart' if restart else 'delivery-model', name,
                             None, after_input=interact, classify=True)
            result['history'] = json.loads(subprocess.check_output(
                [official, here / 'desktop-delivery-replay.mjs', resources, root / name / 'sessions',
                 'model', prompt], env=node, timeout=30))
            trace = log.read_bytes()[offset:]
            result['releasedTasks'] = trace.count(b'stop processing:')
            result['tokens'] = [int(x) for x in re.findall(rb'eval time =[^/]+/\s*(\d+) tokens', trace)]
            result['receipt'] = state(path)['lastDelivery']['messageId']
            print(label, result['history']['endings'], result['tokens'], flush=True)
            report[label] = result
    return report


def malformed_tool(root, endpoint):
    # The MCP history fixture selects standard. No MCP service is configured.
    home, env, report = prepare(root, endpoint, 'mcp')
    prompt = ('Use the ask_user_question tool once to ask me "Which color?" with two options Red and Blue. '
              'After my answer reply only with my chosen color. No other tools.')

    def interact(pid, started):
        time.sleep(6)
        h = window(pid)
        if not restart:
            click(h, round(280 * 1949 / 760), round(451 * 1949 / 760))
            time.sleep(.35)
            for char in prompt:
                check(user.PostMessageW(h, 0x102, ord(char), 1))
            time.sleep(.7)
            click(h, round(702 * 1949 / 760), round(502 * 1949 / 760))
            for _ in range(300):
                if b'stop processing:' in log.read_bytes()[offset:]:
                    time.sleep(3)
                    break
                time.sleep(.7)
            else:
                raise TimeoutError('no inference')
        image = capture(h)
        image.thumbnail((760, 600))
        image.save(out / f'rt04-malformed-{label}.png')
        check(user.PostMessageW(h, 0x10, 0, 0))
        return round(1000 * (time.monotonic() - started))

    for restart in (False, True):
        label = 'restart' if restart else 'native'
        offset = log.stat().st_size
        result = measure([native], env, root / 'history workspace', interact, classify=True)
        result['history'] = json.loads(subprocess.check_output(
            [official, here / 'desktop-delivery-replay.mjs', resources, home / 'sessions', 'question'],
            env=node, timeout=30))
        result['releasedTasks'] = log.read_bytes()[offset:].count(b'stop processing:')
        report[label] = result
        if (result['missingStarts'] or result['missingExits'] or result['activeAtDrain']
                or any(e[1] != 'exit' and (e[1] != 'start' or e[4:] != ['node-executor'])
                       for e in result['events'][1:])):
            raise RuntimeError('unexpected product Job')
        history = result['history']
        seq = history['appended']
        if (history['errorCodes'] != ['MALFORMED_RESPONSE'] or history['endings'] != ['error']
                or history['calls'] or history['attempts'] or 'llm/retry' in seq
                or any(e.startswith('tool/') for e in seq)
                or any(seq.count(k) != 1 for k in ('turn/start', 'assistant/attempt', 'turn/end'))
                or result['releasedTasks'] != int(not restart)):
            raise RuntimeError(history)
        if restart and (history != report['native']['history'] or result['created'] != 1):
            raise RuntimeError('unexpected replay')
    (out / 'rt04-malformed.json').write_text(json.dumps(report, indent=2), encoding='utf8')


def verify(report):
    failures = []
    for name in ('native', 'original'):
        product = name == 'native'
        first, reopened = report[name], report[name + 'Restart']
        for result in (first, reopened):
            if (result['missingStarts'] or result['activeAtDrain']
                    or result['missingExits'] != ([] if product else result['confirmedAtDrain'])):
                raise RuntimeError('incomplete process trace')
            if product and any(e[1] != 'exit' and (e[1] != 'start' or e[4:] != ['node-executor'])
                               for e in result['events'][1:]):
                raise RuntimeError('unexpected product process')
        if product and reopened['created'] != 1:
            raise RuntimeError('idle restore started a child')
        events = first['history']
        seq = events['appended']
        writes = events['writes']
        if (first['observation'] != 'ended' or reopened['observation'] != 'ended'
                or first['releasedTasks'] != 1 or reopened['releasedTasks']
                or first['receipt'] != reopened['receipt'] or not first['receipt']
                or [w['type'] for w in writes] != ['agent/inbox/spliced', 'user/message']
                or any(w['id'] != first['receipt'] or not w['hasPrompt'] for w in writes)
                or writes[0]['textHash'] != writes[1]['textHash']
                or any(seq.count(k) != 1 for k in ('turn/start', 'turn/end'))):
            raise RuntimeError(f'{name}: invalid delivery or repeated inference')
        if (events['endings'] != ['completed'] or seq.count('assistant/message') != 1
                or 'assistant/attempt' in seq or 'llm/retry' in seq
                or len(events['replies']) != 1 or not re.search(r'\b142\b', events['replies'][0])
                or not events['attempts'][0]['streamLength']):
            failures.append(name)
        restored = reopened['history']
        if (restored['appended'] not in ([seq] if product else [seq, seq + ['session/end-seed']])
                or dict(restored, appended=seq) != events):
            raise RuntimeError('history changed on reopen')
    # Each home generates its own UUID and may append different setup events.
    if report['native']['history']['writes'][0]['textHash'] != report['original']['history']['writes'][0]['textHash']:
        raise RuntimeError('different inputs')
    return failures


def save(report):
    failures = verify(report)
    report['failedGenerationChecks'] = failures
    (out / 'rt04-model.json').write_text(json.dumps(report, indent=2), encoding='utf8')
    if failures:
        raise RuntimeError(f'expected one completed generation on each side, failed: {failures}')


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference() as endpoint:
        malformed_tool(Path(tmp), endpoint)
    with tempfile.TemporaryDirectory() as tmp, inference() as endpoint:
        save(exercise(Path(tmp), endpoint))
