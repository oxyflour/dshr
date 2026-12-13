"""Compare real model-driven MCP reads across isolated GPUI and release desktops."""
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import time

from desktop_inference import digest, gateway, inference, local, prepare, replay, screenshot, verify_tool_processes
from desktop_input import capture, click, window
from desktop_job import check, measure, user
from desktop_scenario import here, native, out, run

tool = 'mcp__files__read_text_file'
prompt = ('Call the function mcp__files__read_text_file once with exactly these arguments: {"path":"color.txt"}. '
          'Only the path field. Omit all optional fields. Use <tool_call> and </tool_call> for the function call. '
          'No markdown or code blocks. After receiving the tool result, reply only with the file contents. No other tools.')


def native_turn(pid, started):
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
            screenshot(h).save(out / 'rt04-mcp-read.png')
            check(user.PostMessageW(h, 0x10, 0, 0))
            return dict(sent=sent, quit=round((time.monotonic() - started) * 1000))
        time.sleep(1)
    raise TimeoutError('desktop did not finish the MCP turn')


def restart(pid, started):
    time.sleep(6)
    check(user.PostMessageW(window(pid), 0x10, 0, 0))
    return 'reopened'


def exercise(root, endpoint):
    home, env, report = prepare(root, endpoint, 'mcp')
    workspace = root / 'history workspace'
    original = root / 'original'
    marker = 'Blue' + str(10000 + secrets.randbelow(89999))
    target = workspace / 'color.txt'
    target.write_text(marker, encoding='utf8')
    runtime = shutil.which('node')
    package = out / 'rt04-mcp-tools/node_modules/@modelcontextprotocol/server-filesystem'
    entry = package / 'dist/index.js'
    version = json.loads((package / 'package.json').read_bytes())['version']
    if not runtime or version != '2.4.3':
        raise RuntimeError('expected Node and @modelcontextprotocol/server-filesystem 2.4.3')
    command = [runtime, str(entry), '--read-only', '--confine-roots', str(workspace)]
    patch = original / 'profiles/desktop/cordis.patch.yml'
    config = json.loads(patch.read_bytes())
    server = dict(transport='stdio', command=runtime, args=command[1:], enabled=True)
    config.append(dict(id='mcp-manager', config=dict(servers=dict(files=server))))
    patch.write_text(json.dumps(config), encoding='utf8')
    shutil.copyfile(patch, home / 'official-desktop/profiles/desktop/cordis.patch.yml')
    report.update(prompt=prompt, marker=marker, serverVersionMcp=version, mcpEntrySha256=digest(entry),
                  nodeVersion=subprocess.check_output([runtime, '--version'], text=True).strip())

    def reference(*_):
        probe = ['node', here / 'desktop-interaction-probe.mjs', root / 'electron']
        subprocess.run([*probe, 'send', prompt], timeout=90, check=True)
        deadline = time.monotonic() + 400
        while time.monotonic() < deadline:
            time.sleep(3)
            state = json.loads(subprocess.check_output([*probe, 'inspect'], timeout=20))
            if not any(label == '停止生成' for _, label in state):
                return 'settled'
        raise TimeoutError('release did not finish the MCP turn')

    def save(name, result, store):
        result['history'] = replay(store)
        report[name] = result
        (out / 'rt04-mcp-read.json').write_text(json.dumps(report, indent=2), encoding='utf8')

    for name, callback in [('native', native_turn), ('nativeRestart', restart)]:
        result = measure([native], env, workspace, callback, classify=command)
        save(name, result, home)
    for name, scenario, callback in [('original', 'delivery-model', reference),
                                     ('originalRestart', 'delivery-restart', None)]:
        result = run(root, scenario, 'original', None, after_input=callback, classify=command)
        save(name, result, original)
    if target.read_bytes() != marker.encode():
        raise RuntimeError('source file changed')
    return report


def verify(report):
    verify_tool_processes(report, mcp=True)
    if report['marker'] in report['prompt']:
        raise RuntimeError('answer leaked in prompt')
    for key in ('native', 'original'):
        first = report[key]
        restart = report[key + 'Restart']
        for run_result in (first, restart):
            if (run_result['missingStarts'] or run_result['activeAtDrain']
                    or run_result['missingExits'] != ([] if key == 'native' else run_result['confirmedAtDrain'])):
                raise RuntimeError(f'{key} incomplete process trace')
        if not any(row[1] == 'start' and row[3:] == ['node.exe', 'mcp-stdio'] for row in first['events']):
            raise RuntimeError(f'{key} missing isolated MCP server')
        history = first['history']
        after = restart['history']
        seq = history['appended']
        if (after['appended'] not in ([seq] if key == 'native' else [seq, [*seq, 'session/end-seed']])
                or dict(after, appended=seq) != history):
            raise RuntimeError(f'{key} replay changed')
        if (history['endings'] != ['completed'] or history['errorCodes']
                or any(seq.count(event) != 1 for event in ('turn/start', 'tool/call', 'tool/result', 'turn/end'))):
            raise RuntimeError(f'{key} expected a completed turn with one real tool dispatch')
        call, receipt = history['toolEvents']
        model_call, = history['calls']
        message = receipt['message']
        if (tool not in history['toolNames'][0] or model_call['name'] != tool or call['name'] != tool
                or model_call['id'] != call['callId'] or message['toolCallId'] != call['callId']
                or message['source']['callId'] != call['callId'] or message['isError']
                or json.loads(model_call['arguments']) != {'path': 'color.txt'}
                or json.loads(call['arguments']) != {'path': 'color.txt'}
                or message['role'] != 'tool' or message['content'] != [dict(type='text', text=report['marker'])]
                or history['replies'][-1].count(report['marker']) != 1):
            raise RuntimeError(f'{key} unexpected MCP call, receipt or answer')


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference(trace=local / 'mcp-read.log') as upstream, gateway(upstream) as endpoint:
        report = exercise(Path(tmp), endpoint)
        verify(report)
