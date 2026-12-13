"""Compare genuine tool calls via a local CPU model and a Messages gateway."""
import json
import os
from pathlib import Path
import tempfile
import time

from desktop_inference import gateway, inference, local, prepare, replay, screenshot
from desktop_input import capture, click, window
from desktop_job import check, measure, user
from desktop_scenario import native, out

prompt = ('Use the ask_user_question tool once to ask me "Which color?" with two options Red and Blue. '
          'After my answer reply only with my chosen color. No other tools.')


def native_turn(pid, started):
    time.sleep(6)
    hwnd = window(pid)

    def point(x, y):
        click(hwnd, round(x * 1949 / 760), round(y * 1949 / 760))

    def wait_for(label, matches, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            image = screenshot(hwnd)
            if matches(image):
                image.save(out / f'rt04-question-{label}.png')
                return round((time.monotonic() - started) * 1000)
            time.sleep(.7)
        image.save(out / 'rt04-question-timeout.png')
        raise TimeoutError(label)

    if capture(hwnd).size != (1949, 1394):
        raise RuntimeError('expected reference GPUI geometry')
    point(280, 451)
    time.sleep(.35)
    for char in prompt:
        check(user.PostMessageW(hwnd, 0x102, ord(char), 1))
    time.sleep(.7)
    point(702, 502)
    timings = dict(sent=round((time.monotonic() - started) * 1000))
    timings['question'] = wait_for('pending', lambda im: (
        118 < im.getpixel((697, 394))[0] < 134 and im.getpixel((226, 288))[:2] == (44, 44)), 300)
    point(269, 293)
    timings['selected'] = wait_for('blue', lambda im: im.getpixel((697, 394))[0] > 230, 8)
    point(702, 400)
    timings['finished'] = wait_for('completed', lambda im: (
        im.getpixel((697, 394))[0] < 80 and im.getpixel((702, 502))[2] < 200), 150)
    time.sleep(2)
    check(user.PostMessageW(hwnd, 0x10, 0, 0))
    return timings


def reopen(pid, started):
    time.sleep(6)
    hwnd = window(pid)
    screenshot(hwnd).save(out / 'rt04-question-reopen.png')
    check(user.PostMessageW(hwnd, 0x10, 0, 0))
    return 'reopened'


def verify_turn(result):
    history = result['history']
    seq = history['appended']
    if (history['endings'] != ['completed'] or history['errorCodes']
            or len(history['calls']) != 1 or len(history['toolEvents']) != 2
            or any(seq.count(k) != 1 for k in ('turn/start', 'tool/call', 'tool/result', 'turn/end'))):
        raise RuntimeError('expected one completed turn with one tool call')
    call, receipt = history['toolEvents']
    model_call = history['calls'][0]
    message = receipt['message']
    if (call['name'] != 'ask_user_question' or model_call['name'] != call['name']
            or model_call['id'] != call['callId'] or message['toolCallId'] != call['callId']
            or message['isError'] or message['role'] != 'tool'):
        raise RuntimeError('unexpected question dispatch')
    question, = json.loads(call['arguments'])['questions']
    answer = json.loads(message['content'][0]['text'])
    if (not any(option['label'] == 'Blue' for option in question['options'])
            or answer['answers'] != [dict(id=question['id'], selected=['Blue'])]):
        raise RuntimeError('answer did not match selection')
    return history['replies'][-1]


def verify(report):
    first = report['native']
    reopened = report['nativeRestart']
    for result in [first, reopened]:
        if result['missingStarts'] or result['missingExits'] or result['activeAtDrain']:
            raise RuntimeError('incomplete Job trace')
    allowed = {('DeepSeek Harness.exe', 'node-executor'),
               ('DeepSeek Harness.exe', 'workspace-git-probe'), ('git.exe',), ('conhost.exe',)}
    root = first['events'][0]
    if root[1] != 'start' or root[3:] != ['dshr.exe']:
        raise RuntimeError('unexpected product entry')
    live = {root[2]: 'desktop'}
    for ms, kind, pid, *detail in first['events'][1:]:
        if kind == 'start':
            if tuple(detail) not in allowed:
                raise RuntimeError(f'unexpected child {detail}')
            if detail[0] in ('git.exe', 'conhost.exe') and 'workspace-git-probe' not in live.values():
                raise RuntimeError('Git outside workspace recording')
            live[pid] = detail[-1]
        elif kind == 'exit':
            live.pop(pid)
        else:
            raise RuntimeError('abnormal process exit')
    if live or reopened['created'] != 1 or first['history'] != reopened['history']:
        raise RuntimeError('history or process state changed on reopen')
    if verify_turn(first).strip().rstrip('.') != 'Blue':
        raise RuntimeError('answer not reflected in final reply')


def exercise(root, endpoint):
    home, env, report = prepare(root, endpoint, 'mcp')
    report['prompt'] = prompt
    for name, callback in [('native', native_turn), ('nativeRestart', reopen)]:
        result = measure([native], env, root / 'history workspace', callback, classify=True)
        result['history'] = replay(home)
        report[name] = result
        print(name, result['events'], result['history']['endings'], flush=True)
    return report


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference(trace=local / 'question-server.log') as upstream, gateway(upstream) as endpoint:
        report = exercise(Path(tmp), endpoint)
        (out / 'rt04-question.json').write_text(json.dumps(report, indent=2), encoding='utf8')
        verify(report)
