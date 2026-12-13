"""Compare working_directory dispatch, persistence and restart with the release."""
import json
import os
from pathlib import Path
import tempfile

from desktop_inference import gateway, inference, local, prepare
from desktop_tool_pair import paired_receipts, run_pair

prompt = ('Call the function working_directory once with exactly these arguments: {"cd":"notes"}. '
          'Use <tool_call> and </tool_call> for the function call. No markdown or code blocks. '
          'After receiving the tool result, reply only OK. No other tools.')


def verify(report, target):
    for key, history, call, model, message in paired_receipts(report):
        if (call['name'] != 'working_directory' or model['name'] != call['name']
                or call['name'] not in history['toolNames'][0]
                or json.loads(call['arguments']) != {'cd': 'notes'}
                or json.loads(model['arguments']) != {'cd': 'notes'}
                or model['id'] != call['callId'] or message['toolCallId'] != call['callId']
                or message['role'] != 'tool' or message['isError']
                or message['source']['callId'] != call['callId']
                or history.get('directories') != [str(target)]
                or message['content'] != [dict(type='text', text=str(target))]):
            raise RuntimeError(f'{key} directory change or receipt mismatch')


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference(trace=local / 'directory.log') as upstream, gateway(upstream) as endpoint:
        root = Path(tmp)
        home, env, report = prepare(root, endpoint, 'mcp')
        target = root / 'history workspace' / 'notes'
        target.mkdir()
        report['prompt'] = prompt
        run_pair(root, home, env, report, 'directory')
        verify(report, target)
