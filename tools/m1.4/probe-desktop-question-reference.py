"""Probe the same tool scenario independently in the locked upstream desktop."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_inference import gateway, inference, local, prepare, replay
from desktop_scenario import here, out, run

prompt = "Call only ask_user_question once with these exact arguments: {\"questions\":[{\"id\":\"color\",\"question\":\"Which color?\",\"options\":[{\"label\":\"Red\"},{\"label\":\"Blue\"}]}]}. Do not add descriptions. After the user answers, reply only with the selected color."


def reference(root, endpoint):
    _, _, report = prepare(root, endpoint, 'mcp')
    probe = ['node', here / 'desktop-interaction-probe.mjs', root / 'electron']

    def interact(*_):
        subprocess.run([*probe, 'send', prompt], timeout=90, check=True)
        answered = False
        deadline = time.monotonic() + 360
        while time.monotonic() < deadline:
            time.sleep(3)
            state = json.loads(subprocess.check_output([*probe, 'inspect'], timeout=20))
            if not answered and any('Blue' in text for text, _ in state):
                subprocess.run([*probe, 'answer', 'Blue'], check=True, timeout=90)
                answered = True
            elif not any(label == '停止生成' for _, label in state):
                return prompt
        raise TimeoutError('original desktop did not settle')

    result = run(root, 'delivery-model', 'original', None, after_input=interact, classify=True)
    result['history'] = replay(root / 'original')
    report['original'] = result
    return report


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    with tempfile.TemporaryDirectory() as tmp, inference(trace=local / 'reference.log') as upstream, gateway(upstream) as endpoint:
        report = reference(Path(tmp), endpoint)
        (out / 'rt04-question-reference.json').write_text(json.dumps(report, indent=2), encoding='utf8')
        if not report['original']['history']['calls']:
            raise RuntimeError('model produced no tool call, reference question not exercised')
