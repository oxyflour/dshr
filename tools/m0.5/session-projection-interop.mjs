import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { mountSessionProjections } from '../../crates/plugin-host/src/projections.mjs';

const [installArg, cliArg, probeArg, report, sampleCount = '21'] = process.argv.slice(2);
assert.ok(installArg && cliArg && probeArg, 'pass the locked DSH installation, dshr, and the persistence probe');
const [installation, cli, probe] = [installArg, cliArg, probeArg].map(file => resolve(file));
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials >= 1);
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
async function load(name) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, name === 'cordis' ? '4.1.0' : version);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
}
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const { Context } = await load('cordis');
const { default: Sessions, Session, SessionId } = await load('dsh-session');
const persistence = await load('dsh-session-persistence-jsonl');
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const scratch = await mkdtemp(join(parent, 'dshr-projection-'));
const baseTime = 1795924800000;
const numTurns = 1000;
const deltas = 120;
const workspace = join(scratch, '工作区');
const directory = join(workspace, '第二个目录');
await mkdir(directory, { recursive: true });
const id = 'projection-history';
const messages = [];
const add = (type, data, extra = {}) => messages.push({
  type, seq: messages.length, time: baseTime + messages.length, data, ...extra,
});
for (let turn = 1; turn <= numTurns; turn++) {
  add('turn/start', { turn });
  add('step/start', { turn, step: 1 });
  add('user/message', { id: 'u' + turn, role: 'user', source: { kind: 'user' },
    content: [{ type: 'text', text: '读取并保留当前状态。' }] }, { surfaceOp: 'append' });
  if (turn % 50 === 0) {
    add('session/title', { title: '记录 ' + turn, source: { kind: 'user' }, messageSeqs: [] });
    add('working-directory/change', { cwd: directory });
  }
  if (turn % 10 === 0) add('todo/write', { todos: [{ content: '完成工作', status: 'completed' }] });
  add('assistant/message', { turn, step: 1, stream: [], message: {
    id: 'a' + turn, role: 'assistant', source: { kind: 'model', model: 'test', provider: 'fixture' },
    content: [{ type: 'text', text: '会话历史与投影。'.repeat(40) }],
  } }, { surfaceOp: 'append' });
  add('step/end', { turn, step: 1 });
  add('turn/end', { turn, reason: { kind: 'completed' } });
}

async function withStore(root, compression, use) {
  const context = new Context();
  try {
    await context.plugin(Sessions);
    await context.plugin(persistence.default ?? persistence, { root, compression });
    return await use(context, context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}
async function seed(store, id, cwd, createdAt, events) {
  const handle = await store.create({ id, cwd, createdAt, version: 4, isSeeded: false, delegationDepth: 0 });
  try {
    for (let offset = 0; offset < events.length; offset += 128) await handle.append(events.slice(offset, offset + 128));
    if (!events.length) await handle.flush();
  } finally {
    await handle.close();
  }
}
function runCli(command, root, tail) {
  const at = performance.now();
  const output = spawnSync(cli, [command, '--data-dir', root, ...tail], { encoding: 'utf8', timeout: 20_000 });
  const milliseconds = performance.now() - at;
  assert.ifError(output.error);
  assert.equal(output.status, 0, output.stderr);
  return { value: JSON.parse(output.stdout), milliseconds };
}
async function withProbe(root, use) {
  const child = spawn(probe, [root], { stdio: ['pipe', 'pipe', 'inherit'] });
  const exit = once(child, 'exit');
  const timeout = setTimeout(() => child.kill(), 60_000);
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  try {
    assert.equal((await lines.next()).value, 'ready');
    return await use(async (op, parameters = {}) => {
      child.stdin.write(JSON.stringify({ op, ...parameters }) + '\n');
      const reply = JSON.parse((await lines.next()).value);
      assert.ok(reply.ok, reply.error);
      return reply.value;
    });
  } finally {
    child.stdin.end();
    const [code] = await exit;
    clearTimeout(timeout);
    assert.equal(code, 0);
  }
}
function measured(work) {
  const at = performance.now();
  const value = work();
  return { value, milliseconds: performance.now() - at };
}
async function compare(rust, dsh, validate) {
  const samples = { rust: [], dsh: [] };
  for (let i = -2; i < trials; i++) {
    const pair = {};
    const operations = { rust, dsh };
    for (const side of i % 2 === 0 ? ['rust', 'dsh'] : ['dsh', 'rust']) pair[side] = await operations[side]();
    validate(pair.rust.value, pair.dsh.value);
    if (i >= 0) for (const side of Object.keys(samples)) samples[side].push(pair[side].milliseconds);
  }
  return Object.fromEntries(Object.entries(samples).map(([side, values]) => {
    const sorted = values.toSorted((a, b) => a - b);
    return [side, { samples: values, p50Ms: sorted[Math.ceil(trials * .50) - 1], p95Ms: sorted[Math.ceil(trials * .95) - 1] }];
  }));
}
const equal = (left, right) => assert.deepEqual(left, right);
const fallback = ['--persistence', 'dsh', '--dsh-install', installation];

const projectionRoot = join(scratch, 'projected');
const projection = await withStore(projectionRoot, 'none', async (context, store) => {
  await seed(store, id, workspace, baseTime, messages);
  const read = await store.open(SessionId(id), 'read');
  const { events } = await read.read();
  const { header, inheritedEventCount } = read;
  await read.close();
  const registry = await mountSessionProjections(context, load);
  const expected = registry.restore({}, events, 0, header, inheritedEventCount).snapshot;
  equal(expected.values, { title: '记录 1000', todos: [{ content: '完成工作', status: 'completed' }], workingDirectory: directory });
  const checkpointAt = events.length - deltas;
  const start = registry.restore({}, events.slice(0, checkpointAt), 0, header, inheritedEventCount).checkpoint;
  function updateFromCheckpoint() {
    const result = [];
    let rows = start;
    for (let begin = checkpointAt; begin < events.length; begin += 10) {
      const restored = registry.restore(rows, events.slice(begin, begin + 10), begin, header, inheritedEventCount);
      rows = restored.checkpoint;
      result.push(restored.snapshot);
    }
    return result;
  }
  const cold = await compare(
    () => runCli('projections', projectionRoot, ['--session', id]),
    () => runCli('projections', projectionRoot, ['--session', id, ...fallback]),
    (rust, dsh) => { equal(rust, expected); equal(dsh, expected); },
  );
  const resident = await withProbe(projectionRoot, async (ask) => ({
    fold: await compare(
      () => ask('measure-projections', { id }),
      () => measured(() => registry.restore({}, events, 0, header, inheritedEventCount).snapshot),
      equal,
    ),
    deltas: await compare(
      () => ask('measure-projection-deltas', { id, tail: deltas }),
      () => measured(updateFromCheckpoint),
      (rust, dsh) => { equal(rust, dsh); equal(rust.at(-1), expected); },
    ),
  }));
  for (const [name, config] of [
    ['dsh-storage'], ['dsh-storage-json', { root: join(scratch, 'storage') }],
    ['dsh-storage-domain', { backend: 'json' }],
    ['dsh-session-projection-cache', { writeEveryEvents: 200, writeIntervalMs: 5000 }],
  ]) {
    const module = await load(name);
    await context.plugin(module.default ?? module, config);
  }
  const live = Session.create(SessionId(id), events, header, inheritedEventCount);
  await context.sessionProjectionCache.write(live);
  const expectedLive = registry.snapshot(live);
  equal(expectedLive.values, expected.values);
  const cached = () => context.sessionProjectionCache.cachedSnapshot(header, ['title', 'workingDirectory', 'todos']);
  equal(cached(), expectedLive);
  const reads = 1000;
  const originalCheckpointRead = measured(() => {
    let last;
    for (let count = 0; count < reads; count++) last = cached();
    return last;
  });
  equal(originalCheckpointRead.value, expectedLive);
  return { events: events.length, cold, resident,
    cachedOriginal: { reads, elapsedMs: originalCheckpointRead.milliseconds,
      asOfSeq: expectedLive.asOfSeq, verifiedStoredCheckpoint: true } };
});

const compressedRoot = join(scratch, 'compressed');
await withStore(compressedRoot, 'zstd', async (_context, store) => {
  await seed(store, id, workspace, baseTime, messages);
  await seed(store, 'empty-projection', workspace, baseTime + 1, []);
});
const empty = runCli('projections', compressedRoot, ['--session', 'empty-projection']).value;
equal(empty, { asOfSeq: -1, values: { workingDirectory: workspace, title: null, todos: null } });
equal(empty, runCli('projections', compressedRoot, ['--session', 'empty-projection', ...fallback]).value);
const profile = join(scratch, 'profile.json');
await writeFile(profile, JSON.stringify({
  dshInstall: installation, dshProfile: { name: 'headless', home: join(scratch, 'dsh-home') },
  plugins: { 'session-persistence-jsonl': 'rust' },
}));
const sharedProfile = ['--session', id, '--profile', profile];
const compressed = runCli('projections', compressedRoot, sharedProfile).value;
equal(compressed, runCli('projections', compressedRoot, [...sharedProfile, '--persistence', 'dsh']).value);
// Reopen the exact history across both engines without changing on-disk data format.
const model = join(scratch, 'resume.json');
await writeFile(model, '[{"text":["Restored from the projection benchmark."]}]');
const resumed = spawnSync(cli, ['run', '--session', id, '--data-dir', compressedRoot, '--script', model,
  '--', 'Start another turn.'], { encoding: 'utf8', timeout: 10_000 });
assert.ifError(resumed.error);
assert.equal(resumed.status, 0, resumed.stderr);
const after = runCli('projections', compressedRoot, sharedProfile).value;
equal(after, runCli('projections', compressedRoot, [...sharedProfile, '--persistence', 'dsh']).value);
equal(after.values, { ...compressed.values, todos: null });
assert.ok(after.asOfSeq > compressed.asOfSeq);

const queryRoot = join(scratch, 'catalog');
const workspaces = await Promise.all(Array.from({ length: 8 }, async (_, i) => {
  const path = join(scratch, 'workspace-' + i);
  await mkdir(path);
  return path;
}));
const sessionCount = 192;
const catalog = await withStore(queryRoot, 'none', async (context, store) => {
  for (let i = 0; i < sessionCount; i++) {
    await seed(store, 'session-' + i, workspaces[i % workspaces.length], baseTime + i, []);
  }
  const query = await load('dsh-session-query-sqlite');
  await context.plugin(query.default, { path: ':memory:', openAt: 'never' });
  const sorted = sessions => sessions.toSorted((a, b) => b.header.createdAt - a.header.createdAt);
  return await withProbe(queryRoot, (ask) => compare(
    () => ask('measure-list'),
    async () => {
      const at = performance.now();
      const value = await context.sessionQuery.listSessions();
      return { value, milliseconds: performance.now() - at };
    },
    (rust, dsh) => { assert.equal(dsh.length, sessionCount); equal(sorted(rust), dsh); },
  ));
});

const result = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, trials, warmups: 2, numTurns,
  projectionKeys: ['title', 'workingDirectory', 'todos'], deltaEvents: deltas, deltaBatchSize: 10,
  projection, emptyHistoryChecked: true, compressedAndOriginalAgree: true,
  sameProfileBackendSwitch: true, todosResetAcrossRestart: true,
  catalog: { workspaces: workspaces.length, sessions: sessionCount, timings: catalog, sqliteOpenAt: 'never' },
}, null, 2) + '\n';
if (report) await writeFile(resolve(report), result);
else process.stdout.write(result);
