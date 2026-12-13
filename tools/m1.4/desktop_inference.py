"""Isolated real-model services and locked desktop history for RT-04."""
from contextlib import contextmanager
import hashlib
import json
import os
import secrets
import shutil
import socket
import subprocess
import time
import urllib.request

from desktop_input import capture
from desktop_scenario import fixture, here, native, node, official, out

resources = official.parent / 'resources'
local = out / 'rt04-local'
model = local / 'model.gguf'
server = local / 'llama/llama-server.exe'
log = local / 'server.log'


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


@contextmanager
def inference(*, trace=log):
    if (digest(model) != '9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031'
            or digest(server) != '8f3d4c007ce18d85ceb1258030510c4270a4a6d4cc6273a29ac348d4a580f9a9'):
        raise RuntimeError('unexpected model or inference server')
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = listener.getsockname()[1]
    endpoint = f'http://127.0.0.1:{port}'
    key = secrets.token_hex(24)
    env = {k: v for k, v in os.environ.items() if not k.startswith('LLAMA_')}
    with trace.open('wb') as output:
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


@contextmanager
def gateway(upstream):
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = listener.getsockname()[1]
    with (local / 'question-gateway.log').open('wb') as log:
        proc = subprocess.Popen(['node', here / 'rt04-gateway/gateway.mjs', str(port), upstream],
                                cwd=local / 'gateway', stdout=log, stderr=subprocess.STDOUT)
        try:
            for _ in range(80):
                if proc.poll() is not None:
                    raise RuntimeError('gateway exited')
                try:
                    with socket.create_connection(('127.0.0.1', port), timeout=.2):
                        break
                except OSError:
                    time.sleep(.15)
            else:
                raise TimeoutError('gateway')
            yield f'http://127.0.0.1:{port}'
        finally:
            proc.terminate()
            proc.wait(10)


def screenshot(hwnd):
    image = capture(hwnd)
    image.thumbnail((760, 600))
    return image


def replay(home):
    return json.loads(subprocess.check_output(
        [official, here / 'desktop-delivery-replay.mjs', resources, home / 'sessions', 'question'],
        env=node, timeout=30))


def verify_tool_processes(report, *, mcp=False, image=False):
    first = report['native']
    reopened = report['nativeRestart']
    for result in [first, reopened]:
        if result['missingStarts'] or result['missingExits'] or result['activeAtDrain']:
            raise RuntimeError('incomplete Job trace')
    allowed = {('DeepSeek Harness.exe', 'node-executor'),
               ('DeepSeek Harness.exe', 'workspace-git-probe'), ('git.exe',), ('conhost.exe',)}
    if mcp:
        allowed.add(('node.exe', 'mcp-stdio'))
    if image:
        allowed.add(('DeepSeek Harness.exe', 'attachment-executor'))
    root = first['events'][0]
    if root[1] != 'start' or root[3:] != ['dshr.exe']:
        raise RuntimeError('unexpected product entry')
    live = {root[2]: 'desktop'}
    for ms, kind, pid, *detail in first['events'][1:]:
        if kind == 'start':
            if tuple(detail) not in allowed:
                raise RuntimeError(f'unexpected child {detail}')
            if (mcp or image) and ms < first['observation']['sent']:
                raise RuntimeError('child before submit')
            if detail[-1] == 'mcp-stdio' and 'mcp-stdio' in live.values():
                raise RuntimeError('overlapping stdio servers')
            if detail[0] == 'git.exe' and 'workspace-git-probe' not in live.values():
                raise RuntimeError('Git outside workspace recording')
            if detail[0] == 'conhost.exe' and not {'workspace-git-probe', 'mcp-stdio'}.intersection(live.values()):
                raise RuntimeError('unexpected console')
            live[pid] = detail[-1]
        elif kind == 'exit':
            if live.pop(pid) == 'mcp-stdio' and ms > first['observation']['quit']:
                raise RuntimeError('stdio server survived the turn')
        else:
            raise RuntimeError('abnormal process exit')
    if live or reopened['created'] != 1 or first['history'] != reopened['history']:
        raise RuntimeError('history or process state changed on reopen')
