"""Exercise image admission and replay using a local text-only model gateway."""
import base64
import json
import os
import shutil
from pathlib import Path
import tempfile

from PIL import Image
from desktop_inference import digest, gateway, inference, local, prepare
from desktop_scenario import here
from desktop_tool_pair import paired_receipts, run_pair

prompt = ('Call the function read_image once with exactly these arguments: {"file_path":"sample.png"}. '
          'Use <tool_call> and </tool_call> for the function call. No markdown or code blocks. '
          'After receiving the tool result, reply only OK. No other tools.')


def verify(report, *, overflow=False):
    executors = [event for event in report['native']['events']
                 if event[1] == 'start' and event[-1] == 'attachment-executor']
    if len(executors) != (0 if overflow else 1):
        raise RuntimeError('unexpected number of attachment executors')
    attachments = []
    for key, history, call, model, message in paired_receipts(
            report, image=True, expected_end='error' if overflow else 'completed'):
        if (call['name'] != 'read_image' or model['name'] != call['name']
                or call['name'] not in history['toolNames'][0]
                or json.loads(call['arguments']) != {'file_path': 'sample.png'}
                or json.loads(model['arguments']) != {'file_path': 'sample.png'}
                or model['id'] != call['callId'] or message['toolCallId'] != call['callId']
                or message['role'] != 'tool' or message['isError']
                or message['source']['callId'] != call['callId']):
            raise RuntimeError(f'{key} image dispatch or receipt mismatch')
        image, = [p['attachment'] for p in message['content'] if p['type'] == 'image']
        if (not image['attachmentId'].startswith('sha256:') or image['name'] != 'sample.png'
                or [image['width'], image['height']] != report['dimensions']):
            raise RuntimeError(f'{key} unexpected attachment')
        attachments.append(image)
        if overflow and (history['errorCodes'] != ['CONTEXT_WINDOW_EXCEEDED']
                         or image['attachmentId'] != 'sha256:' + report['imageSha256']
                         or history['appended'].count('compaction/end') != 1):
            raise RuntimeError(f'{key} unexpected overflow handling')
    if not overflow and (attachments[0]['mediaType'] != 'image/webp' or attachments[0]['bytes'] != 44):
        raise RuntimeError('unexpected normalized image format or size')
    if attachments[0] != attachments[1]:
        raise RuntimeError('normalized attachment differs from release')


if __name__ == '__main__':
    for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
                'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
        os.environ.pop(key, None)
    for overflow in (False, True):
        name = 'read-image' if overflow else 'small-image'
        with tempfile.TemporaryDirectory() as tmp, inference(trace=local / f'{name}.log') as upstream, gateway(upstream) as endpoint:
            root = Path(tmp)
            home, env, report = prepare(root, endpoint, 'mcp')
            target = root / 'history workspace' / 'sample.png'
            if overflow:
                # The text-only gateway serializes image bytes into the prompt.
                # This real screenshot exceeds the 32768-token context on the second step.
                shutil.copyfile(here.parents[1] / 'docs/progress/evidence/m1.4/rt04-question-blue.png', target)
            else:
                target.write_bytes(base64.b64decode(
                    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='))
            with Image.open(target) as image:
                report.update(prompt=prompt, imageSha256=digest(target), dimensions=list(image.size))
                image.verify()
            run_pair(root, home, env, report, name)
            if digest(target) != report['imageSha256']:
                raise RuntimeError('input file changed')
            verify(report, overflow=overflow)
