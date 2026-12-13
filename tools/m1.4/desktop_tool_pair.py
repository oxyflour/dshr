"""Run a single real tool call and replay the same session in both desktops."""
import json
import subprocess
import time
from functools import partial

from desktop_inference import replay, screenshot, verify_tool_processes
from desktop_input import capture, click, window
from desktop_job import check, measure, user
from desktop_scenario import here, native, out, run


def native_turn(pid, started, *, prompt, name):
    time.sleep(7)
    h = window(pid)
    if capture(h).size != (1949, 1394):
        raise RuntimeError('unexpected window geometry')

    def point(x, y):
        click(h, round(x * 1949 / 760), round(y * 1949 / 760))

    point(280, 451)
    time.sleep(.35)
    for char in prompt:
        check(user.PostMessageW(h, 0x102, ord(char), 1))
    time.sleep(.7)
    sent = round((time.monotonic() - started) * 1000)
    point(702, 502)
    time.sleep(4)
    deadline = time.monotonic() + 400
    while time.monotonic() < deadline:
        if screenshot(h).getpixel((702, 502))[2] < 200:
            time.sleep(2)
            screenshot(h).save(out / f'rt04-{name}.png')
            check(user.PostMessageW(h, 0x10, 0, 0))
            return dict(sent=sent, quit=round((time.monotonic() - started) * 1000))
        time.sleep(1)
    raise TimeoutError('desktop did not finish the tool turn')


def restart(pid, started):
    time.sleep(6)
    check(user.PostMessageW(window(pid), 0x10, 0, 0))
    return 'reopened'


def run_pair(root, home, env, report, artifact, command=True):
    workspace = root / 'history workspace'
    original = root / 'original'
    prompt = report['prompt']

    def reference(*_):
        probe = ['node', here / 'desktop-interaction-probe.mjs', root / 'electron']
        subprocess.run([*probe, 'send', prompt], timeout=90, check=True)
        deadline = time.monotonic() + 400
        while time.monotonic() < deadline:
            time.sleep(3)
            state = json.loads(subprocess.check_output([*probe, 'inspect'], timeout=20))
            if not any(label == '停止生成' for _, label in state):
                return 'settled'
        raise TimeoutError('release did not finish the tool turn')

    def save(name, result, store):
        result['history'] = replay(store)
        report[name] = result
        (out / f'rt04-{artifact}.json').write_text(json.dumps(report, indent=2), encoding='utf8')

    for name, callback in [('native', partial(native_turn, prompt=prompt, name=artifact)), ('nativeRestart', restart)]:
        result = measure([native], env, workspace, callback, classify=command)
        save(name, result, home)
    for name, scenario, callback in [('original', 'delivery-model', reference),
                                     ('originalRestart', 'delivery-restart', None)]:
        result = run(root, scenario, 'original', None, after_input=callback, classify=command)
        save(name, result, original)


def paired_receipts(report, *, mcp=False, image=False, expected_end='completed'):
    verify_tool_processes(report, mcp=mcp, image=image)
    for key in ('native', 'original'):
        first = report[key]
        restart = report[key + 'Restart']
        for run_result in (first, restart):
            if (run_result['missingStarts'] or run_result['activeAtDrain']
                    or run_result['missingExits'] != ([] if key == 'native' else run_result['confirmedAtDrain'])):
                raise RuntimeError(f'{key} incomplete process trace')
        history = first['history']
        after = restart['history']
        seq = history['appended']
        if (after['appended'] not in ([seq] if key == 'native' else [seq, [*seq, 'session/end-seed']])
                or dict(after, appended=seq) != history):
            raise RuntimeError(f'{key} replay changed')
        if (history['endings'] != [expected_end] or (expected_end == 'completed' and history['errorCodes'])
                or any(seq.count(event) != 1 for event in ('turn/start', 'tool/call', 'tool/result', 'turn/end'))):
            raise RuntimeError(f'{key} expected one real tool dispatch with the specified turn outcome')
        call, receipt = history['toolEvents']
        model_call, = history['calls']
        message = receipt['message']
        yield key, history, call, model_call, message
