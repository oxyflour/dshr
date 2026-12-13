"""Probe the same tool scenario independently in the locked upstream desktop."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_inference import gateway, inference, local, prepare, replay
from desktop_question import prompt, verify_turn
from desktop_scenario import here, out, run


def reference(root, endpoint):
    _, _, report = prepare(root, endpoint, 'mcp')
    report['prompt'] = prompt
    probe = ['node', here / 'desktop-interaction-probe.mjs', root / 'electron']

    def interact(*_):
        subprocess.run([*probe, 'send', prompt], timeout=90, check=True)
        answered = False
        deadline = time.monotonic() + 360
        while time.monotonic() < deadline:
            time.sleep(3)
            state = json.loads(subprocess.check_output([*probe, 'inspect'], timeout=20))
            if not answered and any(label == 'Blue' for _, label in state):
                subprocess.run([*probe, 'answer', 'Blue'], check=True, timeout=90)
                answered = True
            elif not any(label == '停止生成' for _, label in state):
                return dict(answered=answered)
        raise TimeoutError('original desktop did not settle')

    result = run(root, 'delivery-model', 'original', None, after_input=interact, classify=True)
    result['history'] = replay(root / 'original')
    report['original'] = result
    (out / 'rt04-question-reference-live.json').write_text(json.dumps(report, indent=2), encoding='utf8')
    result = run(root, 'delivery-restart', 'original', None, classify=True)
    result['history'] = replay(root / 'original')
    report['originalRestart'] = result
    return report


def verify(report):
    first = report['original']
    reopened = report['originalRestart']
    for result in (first, reopened):
        if (result['missingStarts'] or result['activeAtDrain']
                or result['missingExits'] != result['confirmedAtDrain']):
            raise RuntimeError('incomplete release Job trace')
    if not first['observation']['answered']:
        raise RuntimeError('the question was not answered through the release UI')
    if verify_turn(first).strip() != 'The selected color is Blue.':
        raise RuntimeError('the release response did not include the chosen color')
    history = first['history']
    seq = history['appended']
    after = reopened['history']
    if after['appended'] not in (seq, [*seq, 'session/end-seed']) or dict(after, appended=seq) != history:
        raise RuntimeError('question replay changed on restart')


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference(trace=local / 'reference.log') as upstream, gateway(upstream) as endpoint:
        report = reference(Path(tmp), endpoint)
        (out / 'rt04-question-reference-live.json').write_text(json.dumps(report, indent=2), encoding='utf8')
        verify(report)
