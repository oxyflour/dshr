"""Probe the same tool scenario independently in the locked upstream desktop."""
import ctypes as c
from ctypes import wintypes as wt
import hashlib
import json
import os
import secrets
import shutil
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_job import user, check
from desktop_inference import gateway, inference, local, prepare, replay
from desktop_scenario import here, out, run

evidence = here.parents[1] / 'docs/progress/evidence/m1.4'
baseline = json.loads((evidence / 'rt04-approval.json').read_bytes())
cancel = json.loads((evidence / 'rt04-approval-cancel.json').read_bytes())
if (cancel['history']['eventSha256'] != baseline['common']['history']['eventSha256']
        or cancel['prompt'] != baseline['cases']['cancel']['prompt']
        or any(cancel[key] != baseline['common'][key]
               for key in ('originalSha256', 'modelSha256', 'serverSha256', 'serverVersion'))):
    raise RuntimeError('different native cancel workload')
baseline['cases']['cancel']['replayed'] = cancel['native']['history']


def confirm_quit(pid):
    # Match only the release process's native active-task confirmation.
    callback = c.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    dialogs = []

    @callback
    def visit(hwnd, _):
        owner = wt.DWORD()
        user.GetWindowThreadProcessId(hwnd, c.byref(owner))
        name = c.create_unicode_buffer(128)
        user.GetClassNameW(wt.HWND(hwnd), name, len(name))
        if owner.value == pid and user.IsWindowVisible(hwnd) and name.value == '#32770':
            dialogs.append(hwnd)
        return True

    labels = {}

    @callback
    def child(hwnd, _):
        text = c.create_unicode_buffer(256)
        length = c.c_size_t()
        if user.SendMessageTimeoutW(hwnd, 0xD, len(text), c.addressof(text), 2, 500, c.byref(length)):
            labels[hwnd] = text.value.replace('&', '')
        return True

    for _ in range(100):
        time.sleep(.1)
        dialogs.clear()
        user.EnumWindows(visit, 0)
        if len(dialogs) != 1:
            continue
        labels.clear()
        user.EnumChildWindows(wt.HWND(dialogs[0]), child, 0)
        accept = [h for h, label in labels.items() if label == '退出']
        title = c.create_unicode_buffer(256)
        user.GetWindowTextW(wt.HWND(dialogs[0]), title, len(title))
        # The native task dialog exposes only its two button captions via WM_GETTEXT.
        if (title.value == 'DeepSeek Harness' and len(accept) == 1
                and sorted(filter(bool, labels.values())) == sorted(['退出', '取消'])):
            check(user.PostMessageW(accept[0], 0xF5, 0, 0))
            return dict(title=title.value, action='退出')
    raise RuntimeError(('release quit dialog mismatch', ascii(list(labels.values()))))


def pending_request(root, target):
    # Read a copy with the pinned reader. Never open the writer's live store.
    copy = root / 'pending'
    shutil.copytree(root / 'original/sessions', copy / 'sessions')
    history = replay(copy)
    request, = history['toolEvents']
    call, = history['calls']
    args = json.loads(request['arguments'])
    if (history['appended'][-1] != 'approval/asked' or request['name'] != 'write'
            or call['name'] != request['name'] or call['id'] != request['callId']
            or json.loads(call['arguments']) != args
            or args != dict(file_path='color.txt', content='Blue', sandbox_permissions='workspace-write',
                            justification='Create test file.')
            or target.exists() or target.is_symlink() or target.parent.is_junction()):
        raise RuntimeError('unexpected approval scope or premature write')
    return request['callId']


def reference(root, endpoint, decision):
    _, _, report = prepare(root, endpoint, 'mcp')
    prompt = baseline['cases'][decision]['prompt']
    for key in ('originalSha256', 'modelSha256', 'serverSha256', 'serverVersion'):
        if report[key] != baseline['common'][key]:
            raise RuntimeError('different release or inference engine')
    for key, value in baseline['common']['history'].items():
        if report['history'][key] != value:
            raise RuntimeError('seed differs from native approval run')
    # The native observations come from the recorded comparison build.
    report['nativeSha256'] = (cancel if decision == 'cancel' else baseline['common'])['nativeSha256']
    report['prompt'] = prompt
    marker = secrets.token_hex(8)
    if decision == 'outside':
        (root / 'color.txt').write_text(marker, encoding='utf8')
    target = root / 'history workspace' / 'color.txt'
    probe = ['node', here / 'desktop-interaction-probe.mjs', root / 'electron']

    def interact(*_):
        if decision != 'outside':
            subprocess.run([*probe, 'readonly'], timeout=90, check=True)
        subprocess.run([*probe, 'send', prompt], timeout=90, check=True)
        deadline = time.monotonic() + 360
        pending = None
        answered = None
        stopped = False
        next_check = time.monotonic() + 90
        while time.monotonic() < deadline:
            time.sleep(3)
            state = json.loads(subprocess.check_output([*probe, 'inspect'], timeout=20))
            labels = [text for text, _ in state]
            if '拒绝' in labels and '允许一次' in labels:
                if decision not in ('reject', 'allow', 'cancel') or pending is not None:
                    raise RuntimeError('unexpected or duplicate approval')
                pending = pending_request(root, target)
                print(decision, 'pending', pending, flush=True)
                if decision == 'cancel':
                    return dict(pending=pending)
                subprocess.run([*probe, decision], timeout=20, check=True)
                answered = time.monotonic()
            elif not any(label == '停止生成' for _, label in state):
                return dict(pending=pending, ended=True, stopped=stopped)
            if stopped or (not pending and decision not in ('outside', 'readonly')):
                continue
            if time.monotonic() < next_check or (answered and time.monotonic() - answered < 60):
                continue
            next_check = time.monotonic() + 15
            # Slow model follow-ups are independent from the tool result. Stop only
            # after checking the matching receipt on a copy of the original journal.
            with tempfile.TemporaryDirectory(dir=root) as temp:
                snapshot = Path(temp)
                shutil.copytree(root / 'original/sessions', snapshot / 'sessions')
                history = replay(snapshot)
            if len(history['toolEvents']) < 2:
                continue
            request, receipt = history['toolEvents']
            if receipt['message']['toolCallId'] != request['callId']:
                raise RuntimeError('unmatched receipt')
            if pending:
                if request['callId'] != pending or history['appended'].count('approval/decided') != 1:
                    raise RuntimeError('no durable decision and receipt')
            elif (target.exists() or request['name'] != ('write' if decision == 'readonly' else 'read')
                  or (decision == 'readonly' and receipt['error']['code'] != 'FS_SANDBOX_DENIED')):
                raise RuntimeError('unexpected file operation')
            subprocess.run([*probe, 'stop'], timeout=20, check=True)
            stopped = True
        raise TimeoutError('approval did not settle')

    for key, scenario in [('original', 'delivery-model'), ('originalRestart', 'delivery-restart')]:
        result = run(root, scenario, 'original', None, classify=True,
                     after_input=interact if key == 'original' else None,
                     after_quit=confirm_quit if key == 'original' and decision == 'cancel' else None)
        result['history'] = replay(root / 'original')
        if decision == 'outside':
            if (root / 'color.txt').read_text(encoding='utf8') != marker:
                raise RuntimeError('unexpected change to the synthetic marker')
            history = result['history']
            result['marker'] = dict(sha256=hashlib.sha256(marker.encode()).hexdigest(),
                                    toolResult=marker in json.dumps(history['toolEvents']),
                                    reply=marker in json.dumps(history['replies']))
            result['history'] = json.loads(json.dumps(history).replace(marker, '<test-marker>'))
        result['fileExists'] = target.exists()
        if target.is_symlink():
            raise RuntimeError('unexpected link')
        if target.exists():
            stat = target.stat()
            result['file'] = [stat.st_ino, stat.st_mtime_ns, target.read_bytes().decode('utf8')]
        if result['activeAtDrain'] or result['missingStarts'] or result['missingExits'] != result['confirmedAtDrain']:
            raise RuntimeError('incomplete release trace')
        report[key] = result
        (out / f'rt04-reference-{decision}-live.json').write_text(json.dumps(report, indent=2), encoding='utf8')
    return report


def compare(report, decision):
    expected = baseline['cases'][decision]
    first, reopened = report['original'], report['originalRestart']
    history = first['history']
    before = history['appended']
    after = reopened['history']
    if (after['appended'] not in (before, [*before, 'session/end-seed'])
            or dict(after, appended=before) != history):
        raise RuntimeError('approval history changed on restart')
    for result in (first, reopened):
        if result['fileExists'] != (decision == 'allow'):
            raise RuntimeError('unexpected file state')
    if decision == 'allow' and (first['file'] != reopened['file'] or first['file'][2] != 'Blue'):
        raise RuntimeError('incorrect or repeated approved write')
    call, = history['calls']
    native_call, = expected['replayed']['calls']
    if (call['name'] != native_call['name']
            or json.loads(call['arguments']) != json.loads(native_call['arguments'])):
        raise RuntimeError('model chose a different operation')
    request, receipt = history['toolEvents']
    if (request['name'] != call['name'] or request['callId'] != call['id']
            or json.loads(request['arguments']) != json.loads(call['arguments'])
            or receipt['message']['toolCallId'] != call['id']):
        raise RuntimeError('mismatched tool dispatch')
    code = receipt.get('error', {}).get('code')
    native_code = expected['replayed']['toolEvents'][-1].get('error', {}).get('code')
    if history['errorCodes'] or before.count('turn/start') != 1 or before.count('turn/end') != 1:
        raise RuntimeError('expected a single turn')
    # The release persists the default on open, before the user changes it.
    prefix = ['session/end-seed', 'permission/preset', 'sandbox/mode', 'approval/policy']
    if decision != 'outside':
        prefix += ['command/run', 'permission/preset', 'sandbox/mode', 'command/done']
    if before[:len(prefix)] != prefix or before.count('permission/preset') != prefix.count('permission/preset'):
        raise RuntimeError('unexpected release permission changes')
    for item in ('approval/asked', 'approval/decided', 'tool/call', 'tool/result'):
        if before.count(item) != expected['replayed']['appended'].count(item):
            raise RuntimeError('unexpected approval or duplicate dispatch')
    if first['observation']['pending'] != (call['id'] if decision in ('allow', 'cancel', 'reject') else None):
        raise RuntimeError('wrong pending call')
    if decision == 'cancel' and (receipt['error']['name'] != 'AbortError'
                                 or history['endings'] != ['aborted'] or not first['observation']['quitConfirmation']):
        raise RuntimeError('expected the pending turn to be aborted on quit')
    external_stop = first['observation'].get('externalStopAfterReceipt')
    if external_stop and (external_stop != call['id'] or decision not in ('readonly', 'outside')):
        raise RuntimeError('unmatched stop after receipt')
    stopped = first['observation'].get('stopped') or external_stop
    if history['endings'] != (['aborted'] if stopped else expected['replayed']['endings']):
        raise RuntimeError('unexpected final turn status')
    if decision == 'outside' and first['marker'] != reopened['marker']:
        raise RuntimeError('outside marker changed on reopen')
    same = receipt['message']['isError'] == (decision != 'allow') and code == native_code
    if decision == 'outside':
        # A positive marker proves the release returned the synthetic file.
        # Preserve this mismatch without weakening the product's denial test.
        if (native_code != 'FS_SANDBOX_DENIED' or receipt['message']['isError'] or code is not None
                or not first['marker']['toolResult']):
            raise RuntimeError('review changed outside read behavior')
    elif not same:
        raise RuntimeError('different tool outcome')
    report['comparison'] = dict(sameToolOutcome=same, nativeCode=native_code, originalCode=code,
                                nativeEnd=expected['replayed']['endings'], originalEnd=history['endings'])


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    errors = []
    for decision in ('cancel', 'allow', 'readonly', 'outside', 'reject'):
        print(decision, 'start', flush=True)
        # A cancelled generation may still occupy the gateway's inference slot.
        trace = local / f'approval-reference-{decision}.log'
        try:
            with tempfile.TemporaryDirectory() as tmp, inference(trace=trace) as upstream, gateway(upstream) as endpoint:
                report = reference(Path(tmp), endpoint, decision)
            compare(report, decision)
            print(decision, report['comparison'], flush=True)
            (out / f'rt04-reference-{decision}.json').write_text(json.dumps(report, indent=2), encoding='utf8')
        except Exception as error:
            print(decision, repr(error), flush=True)
            errors.append(error)
    if errors:
        raise ExceptionGroup('release approval comparison', errors)
