import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const [installation, executable] = process.argv.slice(2);
assert.ok(installation && executable, 'pass the DSH installation and dshr executable');
const cli = resolve(executable);
const require = createRequire(resolve(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, version);
const upstream = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, persistence] = await Promise.all([
  upstream('cordis'), upstream('dsh-session'), upstream('dsh-session-persistence-jsonl'),
]);

const scratch = await mkdtemp(join(tmpdir(), 'dshr-core-interop-'));
const root = join(scratch, 'sessions');
const workspace = join(scratch, '试用 workspace');
await mkdir(workspace);
const script = fileURLToPath(new URL('./scripted-model.json', import.meta.url));
const cancelScript = join(scratch, 'cancel.json');
await writeFile(cancelScript, JSON.stringify([
  { text: ['已收到', '不会收到'], delay_ms: 10000, calls: [{ name: 'count_chars', arguments: { text: 'x' } }] },
]));

function invoke(command, id, extra = [], status = 0) {
  const args = [command, '--data-dir', root, '--workspace', workspace, '--session', id, ...extra];
  const result = spawnSync(cli, args, { encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  assert.equal(result.status, status, result.stderr || result.stdout);
  return result.stdout.trim().split('\n').map((line) => JSON.parse(line));
}

async function withStore(use) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root, compression: 'zstd' });
    return await use(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

async function withUpstream(id, access, use) {
  return withStore(async (store) => {
    const handle = await store.open(SessionId(id), access);
    try {
      return await use(handle);
    } finally {
      await handle.close();
    }
  });
}

const id = '试用-α';
const first = invoke('run', id, ['--script', script, '--allow-tool', 'count_chars', '--json', '--', '第一次']);
const firstCommitted = first.filter(({ type }) => type === 'committed').map(({ event }) => event);
assert.deepEqual(first.filter(({ type }) => type === 'text').map(({ text }) => text), ['开始', '计数', '确认', '完成']);
assert.equal(firstCommitted.find(({ type }) => type === 'tool/result').data.message.content[0].text, '3');
assert.equal(firstCommitted.at(-1).data.reason.kind, 'completed');

await withUpstream(id, 'write', async (handle) => {
  assert.deepEqual((await handle.read()).events, firstCommitted);
  await handle.append([{ type: 'session/title', seq: firstCommitted.length, time: Date.now(),
    data: { title: '由原版修改', messageSeqs: [], source: { kind: 'user' } } }]);
});

const second = invoke('run', id, ['--script', script, '--json', '--', '重开再跑']);
const denied = second.find(({ event }) => event?.type === 'tool/result').event;
assert.equal(denied.data.error.code, 'TOOL_DENIED');
assert.equal(denied.data.message.isError, true);
assert.equal(second[0].event.seq, firstCommitted.length + 1);
assert.equal(second.at(-1).event.data.turn, 2);
const [history] = invoke('history', id);
assert.equal(history.tail, 'complete');
assert.ok(history.events.every(({ seq }, index) => seq === index));
assert.deepEqual(history.events.slice(0, firstCommitted.length), firstCommitted);
assert.equal(history.events.find(({ type }) => type === 'session/title').data.title, '由原版修改');
await withUpstream(id, 'read', async (handle) => {
  assert.equal(handle.header.cwd, workspace);
  assert.deepEqual((await handle.read()).events, history.events);
});

const cancelId = 'cancelled';
const cancelled = invoke('run', cancelId, ['--script', cancelScript, '--allow-tool', 'count_chars',
  '--cancel-after-ms', '1800', '--json', '--', '停止本轮'], 130);
assert.deepEqual(cancelled.filter(({ type }) => type === 'text').map(({ text }) => text), ['已收到']);
assert.ok(!cancelled.some(({ event }) => event?.type === 'tool/call'));
assert.equal(cancelled.at(-1).event.data.reason.kind, 'aborted');
const attempt = cancelled.find(({ event }) => event?.type === 'assistant/message').event;
assert.equal(attempt.data.interrupted, true);
assert.equal(attempt.data.message.content[0].text, '已收到');
const [cancelHistory] = invoke('history', cancelId);
await withUpstream(cancelId, 'read', async (handle) => {
  assert.deepEqual((await handle.read()).events, cancelHistory.events);
});

const resumeScript = join(scratch, 'resume.json');
await writeFile(resumeScript, JSON.stringify([{ text: ['恢复成功'] }]));
const callSeq = firstCommitted.find(({ type }) => type === 'tool/call').seq;
const { type: _headerType, ...logicalHeader } = history.header;
for (const started of [false, true]) {
  const id = started ? 'recover-started' : 'recover-pending';
  const fixture = firstCommitted.slice(0, callSeq + Number(started));
  await withStore(async (store) => {
    const writer = await store.create({ ...logicalHeader, id: SessionId(id) });
    try {
      await writer.append(fixture);
    } finally {
      await writer.close();
    }
  });
  const resumed = invoke('run', id, ['--script', resumeScript, '--json', '--', '恢复后继续']);
  assert.deepEqual(resumed.slice(0, 4).map(({ event }) => event.type),
    ['tool/result', 'step/end', 'turn/end', 'turn/start']);
  const recovered = resumed[0].event;
  assert.equal(recovered.data.error.code, started ? 'TOOL_OUTCOME_UNKNOWN' : 'TOOL_NOT_STARTED');
  assert.deepEqual(recovered.sourceEventSeqs, started ? [callSeq] : undefined);
  assert.equal(recovered.time, fixture.at(-1).time);
  assert.equal(resumed[2].event.data.reason.kind, 'interrupted');
  assert.equal(resumed[3].event.data.turn, 2);
  assert.ok(!resumed.some(({ event }) => event?.type === 'tool/call'));
  const [finalHistory] = invoke('history', id);
  await withUpstream(id, 'read', async (handle) => {
    assert.deepEqual((await handle.read()).events, finalHistory.events);
  });
}

console.log(JSON.stringify({ upstreamVersion: version, originalReadsNativeTurns: true,
  rustResumesAfterOriginalAppend: true, durableTurns: 2, sessionEvents: history.events.length,
  authorizedToolReturnedCharacterCount: true, unauthorizedToolReturnedError: true,
  cancellationExitCode: 130, cancellationRetainedVisiblePrefix: true, cancelledToolNotDispatched: true,
  crashRecovery: { neverStartedDistinguishedFromUnknownOutcome: true, toolNotReplayed: true, originalReadsRecoveredHistory: true },
}, null, 2));
