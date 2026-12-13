"""Compare real model-driven MCP reads across isolated GPUI and release desktops."""
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile

from desktop_inference import digest, gateway, inference, local, prepare
from desktop_scenario import out
from desktop_tool_pair import paired_receipts, run_pair

tool = 'mcp__files__read_text_file'
prompt = ('Call the function mcp__files__read_text_file once with exactly these arguments: {"path":"color.txt"}. '
          'Only the path field. Omit all optional fields. Use <tool_call> and </tool_call> for the function call. '
          'No markdown or code blocks. After receiving the tool result, reply only with the file contents. No other tools.')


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

    run_pair(root, home, env, report, 'mcp-read', command)
    if target.read_bytes() != marker.encode():
        raise RuntimeError('source file changed')
    return report


def verify(report):
    if report['marker'] in report['prompt']:
        raise RuntimeError('answer leaked in prompt')
    for key, history, call, model_call, message in paired_receipts(report, mcp=True):
        first = report[key]
        if not any(row[1] == 'start' and row[3:] == ['node.exe', 'mcp-stdio'] for row in first['events']):
            raise RuntimeError(f'{key} missing isolated MCP server')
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
