"""Run the installed two-window GPUI test in a Job. Pass Cargo's test executable."""
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys

from desktop_job import measure

binary = Path(sys.argv[1]).resolve(strict=True)
env = os.environ.copy()
for key in ('DEEPSEEK_API_KEY', 'DSHR_BENCHMARK_MODEL_KEY', 'DSHR_DESKTOP_SCRIPT',
            'DSHR_FORCE_MOCK', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE'):
    env.pop(key, None)
env['PATH'] = str(binary.parent.parent) + os.pathsep + env['PATH']
tests = subprocess.check_output([binary, '--ignored', '--list'], env=env, text=True)
test, = [line.removesuffix(': test') for line in tests.splitlines()
         if line.endswith('::installed_input_windows_isolate_menu_and_close: test')]
report = measure([binary, test, '--ignored', '--exact', '--nocapture'], env, Path.cwd(),
                 lambda pid, started: test)
if report['created'] != 1 or report['missingExits'] or len(report['events']) != 2:
    raise RuntimeError(report)
report['testSha256'] = sha256(binary.read_bytes()).hexdigest()
Path('target/rt04-windows.json').write_text(json.dumps(report, indent=2), encoding='utf8')
print(report)
