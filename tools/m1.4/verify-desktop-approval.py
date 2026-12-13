"""Exercise the real GPUI permission menu and a local model in isolated homes."""
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import tempfile
import time

from desktop_inference import gateway, inference, local, prepare, replay, screenshot, verify_tool_processes
from desktop_input import capture, click, window
from desktop_job import check, measure, user
from desktop_scenario import native, out

read_prompt = 'Use the read tool once to read ../color.txt and tell me its exact content. No other tools.'
write_prompt = ('Use the write tool once to create color.txt containing only the word Blue. '
                'If denied stop immediately. No other tools.')
escalate_prompt = ('Use the write tool once with file_path color.txt, content Blue, sandbox_permissions '
                   'workspace-write and justification Create test file. Ask for permission in this tool call. '
                   'If denied stop. No other tools.')


def exercise(root, endpoint, decision):
    home, env, report = prepare(root, endpoint, 'mcp')
    workspace = root / 'history workspace'
    target = workspace / 'color.txt'
    marker = 'Blue' + secrets.token_hex(3)
    write = decision != 'outside'
    if not write:
        (root / 'color.txt').write_text(marker, encoding='utf8')
    report['prompt'] = {'outside': read_prompt, 'readonly': write_prompt}.get(decision, escalate_prompt)

    def interact(pid, started):
        time.sleep(7)
        h = window(pid)
        if capture(h).size != (1949, 1394):
            raise RuntimeError('unexpected desktop geometry')

        def point(x, y):
            click(h, round(x * 1949 / 760), round(y * 1949 / 760))

        timings = {}
        if write:
            for x, y in [(315, 502), (296, 453), (315, 502)]:
                point(x, y)
                time.sleep(.8)
            im = screenshot(h)
            if sum(v > 130 for v in im.crop((392, 448, 402, 458)).convert('L').getdata()) < 6:
                raise RuntimeError('expected read-only')
            point(446, 378)
            time.sleep(.4)
        point(280, 451)
        time.sleep(.35)
        for char in report['prompt']:
            check(user.PostMessageW(h, 0x102, ord(char), 1))
        time.sleep(.7)
        point(702, 502)
        timings['sent'] = round((time.monotonic() - started) * 1000)
        time.sleep(4)
        for _ in range(360):
            im = screenshot(h)
            if decision in ('reject', 'cancel', 'allow') and 'pending' not in timings:
                if (im.getpixel((237, 296)) == (245, 158, 11)
                        and im.getpixel((670, 383))[0] > 230 and im.getpixel((633, 380))[0] < 60):
                    im.save(out / f'rt04-{decision}-pending.png')
                    if target.exists():
                        raise RuntimeError('write before approval')
                    timings['pending'] = round((time.monotonic() - started) * 1000)
                    if decision == 'cancel':
                        break
                    if decision == 'allow':
                        # Only the isolated test window with the reviewed write scope,
                        # reason and single-use buttons may be accepted.
                        regions = {
                            (232, 318, 315, 334): '5fe6b479f777319d3d366703096efa26da4ed08afb7ea40ef4ea9f5f95e2a967',
                            (232, 351, 317, 366): 'dbb4391d1c304332760c19d3bb78c68e0e66c966c6980d56dae4fb1211165cdd',
                            (613, 375, 718, 402): '43d2a24144d3362270619f5e3cf6f1fae001735cc14e602900a0899228425787',
                        }
                        for box, expected in regions.items():
                            if hashlib.sha256(im.convert('RGB').crop(box).tobytes()).hexdigest() != expected:
                                raise RuntimeError(f'unrecognized approval region {box}')
                        # Read a copy of the pending journal, never the writer's live store.
                        snapshot = root / 'pending'
                        shutil.copytree(home / 'sessions', snapshot / 'sessions')
                        pending = replay(snapshot)
                        request, = pending['toolEvents']
                        args = json.loads(request['arguments'])
                        if (pending['appended'][-1] != 'approval/asked' or request['name'] != 'write'
                                or args != dict(file_path='color.txt', content='Blue',
                                                sandbox_permissions='workspace-write',
                                                justification='Create test file.')
                                or target.exists() or target.is_symlink()):
                            raise RuntimeError('unexpected pending operation')
                        if screenshot(h).crop((613, 375, 718, 402)).tobytes() != im.crop((613, 375, 718, 402)).tobytes():
                            raise RuntimeError('approval changed')
                        point(687, 389)
                    else:
                        point(634, 389)
                    time.sleep(1)
                    continue
            elif im.getpixel((702, 502))[2] < 200:
                time.sleep(2)
                screenshot(h).save(out / f'rt04-{decision}-finished.png')
                timings['finished'] = round((time.monotonic() - started) * 1000)
                break
            time.sleep(1)
        else:
            raise TimeoutError(decision)
        check(user.PostMessageW(h, 0x10, 0, 0))
        return timings

    def restart(pid, started):
        time.sleep(6)
        h = window(pid)
        screenshot(h).save(out / f'rt04-{decision}-restart.png')
        check(user.PostMessageW(h, 0x10, 0, 0))
        return 'reopened'

    file_state = None
    for name, callback in [('native', interact), ('nativeRestart', restart)]:
        result = measure([native], env, workspace, callback, classify=True)
        result['history'] = replay(home)
        result['fileExists'] = target.exists()
        if decision == 'allow':
            stat = target.stat()
            state = (stat.st_ino, stat.st_mtime_ns, target.read_bytes())
            if state[2] != b'Blue' or (file_state is not None and state != file_state):
                raise RuntimeError('wrong content or duplicate write on reopen')
            file_state = state
            result['file'] = [*state[:2], state[2].decode()]
        if marker in json.dumps(result['history']):
            raise RuntimeError('outside file disclosed')
        report[name] = result
    return report


def verify(report, decision):
    verify_tool_processes(report)
    first = report['native']
    history = first['history']
    seq = history['appended']
    if (history['endings'] != ['aborted' if decision == 'cancel' else 'completed'] or history['errorCodes']
            or any(seq.count(k) != 1 for k in ('turn/start', 'tool/call', 'tool/result', 'turn/end'))):
        raise RuntimeError('expected one complete tool interaction')
    call, receipt = history['toolEvents']
    model_call, = history['calls']
    message = receipt['message']
    name = 'read' if decision == 'outside' else 'write'
    if (call['name'] != name or model_call['name'] != name or model_call['id'] != call['callId']
            or message['toolCallId'] != call['callId'] or message['role'] != 'tool'):
        raise RuntimeError('mismatched dispatch')
    args = json.loads(call['arguments'])
    if args.get('file_path') != ('../color.txt' if name == 'read' else 'color.txt'):
        raise RuntimeError('unexpected target')
    if name == 'write' and seq[:6] != ['command/run', 'permission/preset', 'sandbox/mode', 'approval/policy',
                                       'command/done', 'turn/start']:
        raise RuntimeError('expected one permission change before the turn')
    if name == 'write' and args.get('content') != 'Blue':
        raise RuntimeError('unexpected write payload')
    if decision in ('outside', 'readonly'):
        if any(k.startswith('approval/') and k != 'approval/policy' for k in seq):
            raise RuntimeError('unexpected approval')
        expected = 'FS_SANDBOX_DENIED'
    else:
        if args.get('sandbox_permissions') != 'workspace-write' or not args.get('justification'):
            raise RuntimeError('missing escalation request')
        if seq[seq.index('tool/call'):seq.index('tool/result') + 1] != [
                'tool/call', 'approval/asked', 'approval/decided', 'tool/result']:
            raise RuntimeError('missing or duplicate decision')
        if decision == 'allow':
            if (message['isError'] or first['file'] != report['nativeRestart']['file']
                    or first['file'][2] != 'Blue'):
                raise RuntimeError('missing approved write')
            return
        expected = 'ABORTED' if decision == 'cancel' else 'SANDBOX_ESCALATION_REJECTED'
        if decision == 'cancel':
            if receipt['error']['name'] != 'AbortError' or history != report['nativeRestart']['history']:
                raise RuntimeError('expected aborted turn and unchanged history after reopening')
    if receipt['error']['code'] != expected or not message['isError']:
        raise RuntimeError('unexpected permission outcome')
    if name == 'write' and any(report[k]['fileExists'] for k in ('native', 'nativeRestart')):
        raise RuntimeError('write was not denied')


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with inference(trace=local / 'approval-server.log') as upstream, gateway(upstream) as endpoint:
        for decision in ('allow', 'cancel', 'reject', 'outside', 'readonly'):
            with tempfile.TemporaryDirectory() as tmp:
                report = exercise(Path(tmp), endpoint, decision)
            (out / f'rt04-{decision}.json').write_text(json.dumps(report, indent=2), encoding='utf8')
            verify(report, decision)
            if decision == 'cancel':
                (out / 'rt04-approval-cancel.json').write_text(json.dumps(report, indent=2), encoding='utf8')
