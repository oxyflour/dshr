"""Trace real read-only stdio MCP discovery during a scheduled desktop turn."""
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from desktop_input import window
from desktop_job import check, measure, user
from desktop_scenario import fixture, here, native, node, official, out, run
from desktop_schedule import seed, state

resources = official.parent / 'resources'
package = out / 'rt04-mcp-tools/node_modules/@modelcontextprotocol/server-filesystem'
entry = package / 'dist/index.js'
version = json.loads((package / 'package.json').read_bytes())['version']
if version != '2.4.3':
    raise RuntimeError('expected @modelcontextprotocol/server-filesystem 2.4.3')
runtime = shutil.which('node')
if not runtime:
    raise RuntimeError('Node required')
for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
            'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
    os.environ.pop(key, None)


def arm(base, delay):
    path = seed(base, due=True)
    if delay:
        data = json.loads(path.read_bytes())
        when = datetime.now(timezone.utc) + timedelta(seconds=delay)
        data['tables']['tasks']['rt04-timer']['record']['scheduledAt'] = when.isoformat(
            timespec='milliseconds').replace('+00:00', 'Z')
        path.write_text(json.dumps(data), encoding='utf8')
    return path


def settled(path):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if state(path)['status'] == 'ended':
            time.sleep(5)
            return 'ended'
        time.sleep(.2)
    raise RuntimeError('delivery did not finish')


def record(result, folder, mode):
    result['history'] = json.loads(subprocess.check_output(
        [official, here / 'desktop-delivery-replay.mjs', resources, folder / 'sessions', mode],
        env=node, timeout=30))
    print(mode, folder.name, result['created'], len(result['history']['toolNames']), flush=True)
    return result


def exercise(root, delay, *, legacy=False, minimal=False):
    mode = 'mcp-legacy' if legacy else 'mcp'
    meta = json.loads(subprocess.check_output(
        [official, fixture, resources, root, '3', 'delivery' if legacy else 'mcp'], env=node, timeout=30))
    del meta['workspace']
    home = root / 'native'
    original = root / 'original'
    workspace = root / 'history workspace'
    command = [runtime, str(entry), '--read-only', '--confine-roots', str(workspace)]
    patch = original / 'profiles/desktop/cordis.patch.yml'
    config = json.loads(patch.read_bytes())
    server = dict(transport='stdio', command=runtime, args=command[1:], enabled=True)
    config.append(dict(id='mcp-manager', config=dict(servers=dict(files=server))))
    if minimal:
        config.append(dict(id='agent-preset-registry', config=dict(default='standard', selectedDefault='minimal')))
    patch.write_text(json.dumps(config), encoding='utf8')
    shutil.copytree(original / 'profiles', home / 'official-desktop/profiles')
    env = dict(os.environ, DSH_HOME=str(home), DSHR_DESKTOP_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    path = arm(home / 'official-desktop', delay)

    def interact(pid, started):
        if restart:
            time.sleep(6)
        else:
            settled(path)
        check(user.PostMessageW(window(pid), 0x10, 0, 0))
        return dict(quit=round(1000 * (time.monotonic() - started)))

    report = dict(history=meta, delay=delay, legacy=legacy, minimal=minimal)
    for restart in (False, True):
        result = measure([native], env, workspace, interact, classify=command)
        report['nativeRestart' if restart else 'native'] = record(result, home, mode)
    ref = arm(original, delay)
    result = run(root, 'delivery-missing', 'original', None,
                 after_input=lambda *_: settled(ref), classify=command)
    report['original'] = record(result, original, mode)
    reopened = run(root, 'delivery-restart', 'original', None, classify=command)
    report['originalRestart'] = record(reopened, original, mode)
    compare(report)
    return report


def check_processes(result, product, restart, delay):
    if (result['missingStarts'] or result['activeAtDrain']
            or result['missingExits'] != ([] if product else result['confirmedAtDrain'])):
        raise RuntimeError('incomplete Job trace')
    servers = []
    exits = {}
    for ms, kind, pid, *detail in result['events'][1:]:
        if kind == 'start':
            if detail == ['node.exe', 'mcp-stdio']:
                servers.append((ms, pid))
            elif product and detail not in (['DeepSeek Harness.exe', 'node-executor'], ['conhost.exe']):
                raise RuntimeError(('unknown product child', detail))
        elif kind == 'exit':
            exits[pid] = ms
        elif product:
            raise RuntimeError('abnormal product exit')
    if not product:
        return
    if restart:
        if result['created'] != 1:
            raise RuntimeError('idle history restore started a child')
        return
    if not servers or servers[0][0] < delay * 1000 - 500:
        raise RuntimeError('unexpected stdio activation time')
    for index, (start, pid) in enumerate(servers):
        boundary = servers[index + 1][0] if index + 1 < len(servers) else result['observation']['quit']
        if not start <= exits[pid] <= boundary:
            raise RuntimeError('stdio lifetimes overlapped or outlived the turn')


def compare(report):
    for key in ('native', 'original'):
        check_processes(report[key], key == 'native', False, report['delay'])
        check_processes(report[key + 'Restart'], key == 'native', True, report['delay'])
        snapshot = report[key]['history']
        reopened = report[key + 'Restart']['history']
        # The release may append its seed boundary on reopening a session.
        # Keep it in evidence and reject any other appended event.
        allowed = [snapshot['appended']]
        if key == 'original':
            allowed.append([*snapshot['appended'], 'session/end-seed'])
        if (snapshot['errorCodes'] != ['MISSING_CREDENTIAL'] or snapshot['endings'] != ['error']
                or reopened['appended'] not in allowed or dict(reopened, appended=snapshot['appended']) != snapshot):
            raise RuntimeError(('unexpected turn or redelivery', key))
    actual = report['native']['history']
    expected = report['original']['history']
    for side in (actual, expected):
        writes = side['writes']
        if ([w['type'] for w in writes] != ['agent/inbox/spliced', 'user/message']
                or not all(w['hasPrompt'] for w in writes)
                or len({(w['id'], w['textHash']) for w in writes}) != 1):
            raise RuntimeError('expected one scheduled reminder delivered once')
        if side['presetSelections'] != ([] if report['legacy'] else ['standard']):
            raise RuntimeError('preset was changed during delivery')
        if len(set(side['toolNames'])) != len(side['toolNames']):
            raise RuntimeError('duplicate tools')
    if 'count_chars' in actual['toolNames']:
        raise RuntimeError('test tool advertised in desktop profile')
    if len(actual['mcpSchemas']) != 10:
        raise RuntimeError('incomplete read-only tool catalog')
    same = actual['mcpSchemas'] == expected['mcpSchemas']
    report['comparison'] = dict(sameMcpParameters=same,
                                sameFileParameters=actual['fileParameters'] == expected['fileParameters'],
                                productOnly=sorted(set(actual['toolNames']) - set(expected['toolNames'])),
                                originalOnly=sorted(set(expected['toolNames']) - set(actual['toolNames'])))
    if (set(actual['fileParameters']) != {'read_image', 'working_directory'}
            or not report['comparison']['sameFileParameters']):
        raise RuntimeError('file parameters differ from the release')
    if report['delay'] and not same:
        raise RuntimeError('settled MCP schemas differ from release')


report = dict(serverVersion=version, serverEntrySha256=hashlib.sha256(entry.read_bytes()).hexdigest(),
              nodeVersion=subprocess.check_output([runtime, '--version'], text=True).strip(),
              nativeSha256=hashlib.sha256(native.read_bytes()).hexdigest(),
              originalSha256=hashlib.sha256(official.read_bytes()).hexdigest())
for case, delay in [('legacy', 10), ('minimal', 10), ('delayed', 10), ('immediate', 0)]:
    with tempfile.TemporaryDirectory() as tmp:
        report[case] = exercise(Path(tmp), delay, legacy=case in ('legacy', 'minimal'), minimal=case == 'minimal')
for side in ('native', 'original'):
    names = {case: set(report[case][side]['history']['toolNames']) for case in ('legacy', 'minimal', 'delayed')}
    if names['legacy'] != names['delayed'] or not names['minimal'] < names['legacy']:
        raise RuntimeError(('legacy scope differs from current default', side))
for case in ('legacy', 'minimal', 'delayed'):
    diff = report[case]['comparison']
    gaps = [] if case == 'minimal' else ['plugin_manager', 'workflow']
    if not {'read_image', 'working_directory'} <= set(report[case]['native']['history']['toolNames']):
        raise RuntimeError('registered Core file tools missing from request')
    if diff['productOnly'] or diff['originalOnly'] != sorted(gaps):
        raise RuntimeError(('review changed tool coverage', case, diff))
if report['immediate']['native']['history']['mcpSchemas'] != report['delayed']['original']['history']['mcpSchemas']:
    raise RuntimeError('immediate delivery did not expose the same MCP tools as the settled release')
(out / 'rt04-mcp.json').write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding='utf8')
