"""Recheck archived product Job traces. Behavioral checks live in the scenario drivers."""
from collections import Counter
import json
from pathlib import Path

evidence = Path(__file__).resolve().parents[2] / 'docs/progress/evidence/m1.4'
executor = {('DeepSeek Harness.exe', 'node-executor')}
console = {('conhost.exe',)}
git = console | {('DeepSeek Harness.exe', 'workspace-git-probe'), ('git.exe',)}
mcp = console | {('node.exe', 'mcp-stdio')}
attachment = {('DeepSeek Harness.exe', 'attachment-executor')}
# Product jobs, permitted child image and verified role pairs.
cases = {
    'input-recheck': (8, set()),
    'windows-recheck': (8, set()),
    'menus': (2, set()),
    'switch': (1, set()),
    'syntax-comparison': (1, set()),
    'manage': (1, executor),
    'schedule': (2, executor),
    'recovery': (3, executor),
    'credential-retry': (2, executor),
    'file-bindings': (8, executor | mcp),
    'model': (2, executor),
    'question-pair': (2, executor | git),
    'approval': (8, executor | git),
    'approval-cancel': (2, executor | git),
    'mcp-read': (2, executor | git | mcp),
    'directory-pair': (2, executor | git),
    'images': (4, executor | git | attachment),
}


def jobs(data):
    if isinstance(data, dict):
        if 'created' in data and 'events' in data:
            yield data
        for value in data.values():
            yield from jobs(value)
    elif isinstance(data, list):
        for value in data:
            yield from jobs(value)


def check(row, allowed):
    if (row['activeAtDrain'] or row['missingStarts'] or row['missingExits']
            or row.get('confirmedAtDrain') or row['treePeakSampledBytes'] <= 0):
        raise ValueError('incomplete Job trace or memory measurement')
    live = set()
    started = 0
    previous = 0
    for ms, event, pid, *detail in row['events']:
        if ms < previous:
            raise ValueError('out-of-order timestamps')
        previous = ms
        if event == 'start':
            if pid in live or (started and (not live or tuple(detail) not in allowed)):
                raise ValueError(f'unexpected process {pid} {detail}')
            live.add(pid)
            started += 1
        elif event == 'exit' and pid in live:
            live.remove(pid)
        else:
            raise ValueError(f'unexpected event {event} {pid}')
    if not started or live or started != row['created']:
        raise ValueError('process totals disagree')


def audit(name, expected, allowed):
    data = json.loads((evidence / f'rt04-{name}.json').read_bytes())
    if name == 'syntax-comparison':
        data = data['after']
    elif name == 'approval':
        # Exclude the pre-fix write and cancellation runs. Cancellation was rerun separately.
        data = data['cases']
        del data['cancel']
    elif name == 'windows-recheck':
        data = data['delivery']
    totals = Counter()
    for row in jobs(data):
        if row['events'][0][3] == 'DeepSeek Harness.exe':
            continue  # independent upstream comparison
        if row['events'][0][3:] != ['dshr.exe']:
            raise ValueError('unknown application')
        check(row, allowed)
        totals.update(jobs=1, single=int(row['created'] == 1), processes=row['created'])
    if totals['jobs'] != expected:
        raise ValueError(f'expected {expected} product jobs, found {totals}')
    return totals


if __name__ == '__main__':
    total = Counter()
    for name, (expected, allowed) in cases.items():
        counts = audit(name, expected, allowed)
        print(name, dict(counts))
        total.update(counts)
    print('total', dict(total))
