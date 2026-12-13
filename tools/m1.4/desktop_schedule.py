import json

SESSION = 'desktop-history-benchmark'


def seed(base, *, due=False):
    path = base / 'storages/schedule.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    when = '2026-01-01T00:01:00.000Z' if due else '2099-01-01T00:00:00.000Z'
    task = dict(record=dict(id='rt04-timer', kind='after', title='Inspect report',
                            prompt='Read report', afterSeconds=60, scheduledAt=when),
                involvedSessionIds=[SESSION], status='active', target=dict(kind='session', sessionId=SESSION),
                createdAt='2026-01-01T00:00:00.000Z', updatedAt='2026-01-01T00:00:00.000Z')
    path.write_text(json.dumps({'unit': dict(name='schedule', version=2), 'global': None,
                                'tables': {'tasks': {'rt04-timer': task}}}),
                    encoding='utf8')
    return path


def state(path):
    tasks = json.loads(path.read_bytes())['tables']['tasks']
    if list(tasks) != ['rt04-timer']:
        raise RuntimeError(tasks)
    return tasks['rt04-timer']
