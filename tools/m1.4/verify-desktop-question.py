"""Compare genuine tool calls via a local CPU model and a Messages gateway."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from desktop_inference import gateway, inference, local, prepare, replay, screenshot, verify_tool_processes
from desktop_input import capture, click, move_pointer, window
from desktop_job import check, measure, user
from desktop_question import prompt, verify_turn
from desktop_scenario import here, native, node, official, out


def neighbor_visible(im):
    return im.getpixel((117, 269)) == (58, 54, 53) and im.getpixel((697, 394))[0] < 80


def background_done(im):
    pixels = im.crop((22, 243, 31, 252)).convert('RGB').getdata()
    return sum(g > r + 50 and g > b + 25 for r, g, b in pixels) > 10


def native_turn(home, pid, started):
    time.sleep(6)
    hwnd = window(pid)

    def point(x, y):
        click(hwnd, round(x * 1949 / 760), round(y * 1949 / 760))
        # A stationary cursor over the sidebar opens a tooltip over the
        # answer labels. Move into the unobstructed body after navigation.
        if x < 190:
            move_pointer(hwnd, round(500 * 1949 / 760), round(330 * 1949 / 760))

    def wait_for(label, matches, timeout):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            image = screenshot(hwnd)
            if label == 'pending' and time.monotonic() - started > 30 and image.getpixel((702, 502))[2] < 200:
                image.save(out / 'rt04-question-no-call.png')
                raise RuntimeError('question did not open')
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
    screenshot(hwnd).save(out / 'rt04-question-sent.png')
    timings['question'] = wait_for('pending', lambda im: (
        118 < im.getpixel((697, 394))[0] < 134 and im.getpixel((226, 288))[:2] == (44, 44)), 300)

    # Leave while the original call is outstanding. The other session must
    # show its own composer. Return to the same question and answer once.
    point(53, 269)
    timings['away'] = wait_for('away', neighbor_visible, 10)
    point(53, 246)
    timings['returned'] = wait_for('returned', lambda im: (
        118 < im.getpixel((697, 394))[0] < 134 and im.getpixel((226, 288))[:2] == (44, 44)), 12)
    move_pointer(hwnd, round(269 * 1949 / 760), round(293 * 1949 / 760))
    timings['hover'] = wait_for('hover', lambda im: im.getpixel((490, 294))[0] > 53, 5)
    point(269, 293)
    timings['selected'] = wait_for('blue', lambda im: im.getpixel((697, 394))[0] > 230, 8)
    point(702, 400)
    time.sleep(.4)
    point(53, 269)
    timings['afterSubmit'] = wait_for(
        'after-submit', lambda im: neighbor_visible(im) and not background_done(im), 10)
    for _ in range(80):
        with tempfile.TemporaryDirectory() as tmp:
            snapshot = Path(tmp)
            shutil.copytree(home / 'sessions', snapshot / 'sessions')
            history = replay(snapshot)
        if history['endings']:
            timings['backgroundEndings'] = history['endings']
            break
        time.sleep(1)
    else:
        raise TimeoutError('background question did not complete')
    timings['settledAway'] = wait_for(
        'settled-away', lambda im: neighbor_visible(im) and background_done(im), 5)
    point(53, 246)
    time.sleep(1)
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


def verify(report):
    verify_tool_processes(report)
    first = report['native']
    expected = {'id': 'question-neighbor', 'verified': 6}
    if any(report[key]['neighbor'] != expected for key in ('native', 'nativeRestart')):
        raise RuntimeError('neighboring session changed')
    if first['observation']['backgroundEndings'] != ['completed']:
        raise RuntimeError('original session failed to finish in the background')
    if verify_turn(first).strip() != 'The selected color is Blue.':
        raise RuntimeError('answer not reflected in final reply')


def exercise(root, endpoint):
    home, env, report = prepare(root, endpoint, 'mcp')
    neighbor = [official, here / 'desktop-question-neighbor.mjs', official.parent / 'resources', root]
    subprocess.run([*neighbor, 'create'], env=node, check=True, timeout=30)
    report['prompt'] = prompt
    for name, callback in [('native', lambda pid, start: native_turn(home, pid, start)), ('nativeRestart', reopen)]:
        result = measure([native], env, root / 'history workspace', callback, classify=True)
        result['history'] = replay(home)
        result['neighbor'] = json.loads(subprocess.check_output([*neighbor, 'verify'], env=node, timeout=30))
        report[name] = result
        print(name, result['events'], result['history']['endings'], flush=True)
    return report


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference(trace=local / 'question-server.log') as upstream, gateway(upstream) as endpoint:
        report = exercise(Path(tmp), endpoint)
        (out / 'rt04-question-switch.json').write_text(json.dumps(report, indent=2), encoding='utf8')
        verify(report)
