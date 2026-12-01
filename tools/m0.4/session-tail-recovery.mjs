import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, readdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { constants, zstdCompressSync } from 'node:zlib';

const [install, cli, probe, samples = '0', workerId, workerBatch] = process.argv.slice(2);
assert.ok(install && cli && probe, 'pass DSH installation, dshr and session-writer-probe');
const require = createRequire(resolve(install, 'package.json'));
const baseline = require('@deepseek-ai/dsh/package.json').version;
assert.equal(baseline, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, baseline);
const upstream = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, persistence] = await Promise.all([
  upstream('cordis'), upstream('dsh-session'), upstream('dsh-session-persistence-jsonl'),
]);

async function backend(root, mode, use) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root, compression: mode });
    return await use(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

async function useSession(root, mode, id, access, use) {
  return backend(root, mode, async (store) => {
    const handle = await store.open(SessionId(id), access);
    try {
      return await use(handle);
    } finally {
      await handle.close();
    }
  });
}

if (cli === '--original-append') {
  await useSession(probe, samples, workerId, 'write', (handle) => handle.append(JSON.parse(workerBatch)));
  process.exit(0);
}

const scratch = await mkdtemp(join(tmpdir(), 'dshr-tail-interop-'));
const workspace = join(scratch, '崩溃前工作区');
await mkdir(workspace);
const script = join(scratch, 'resume.json');
await writeFile(script, JSON.stringify([{ text: ['续跑完成'] }]));
const time = 1795924800000;
const turn = { turn: 1 };
const step = { ...turn, step: 1 };
const calls = ['settled', 'started', 'unstarted'].map((id) =>
  ({ type: 'tool-call', id, name: 'count_chars', arguments: '{"text":"a"}' }));
const call = (id) => ({ ...step, callId: id, name: 'count_chars', arguments: '{"text":"a"}' });
const result = { id: 'settled-result', role: 'tool', toolCallId: 'settled', isError: false,
  source: { kind: 'tool', callId: 'settled' }, content: [{ type: 'text', text: '1' }] };
const surfaceOp = 'append';
const events = [
  { type: 'turn/start', data: turn },
  { type: 'step/start', data: step },
  { type: 'user/message', surfaceOp, data: {
    id: 'human', role: 'user', source: { kind: 'user' }, content: [{ type: 'text', text: '需要三个工具调用' }],
  } },
  { type: 'assistant/message', surfaceOp, data: {
    ...step, stream: [], message: { id: 'assistant', role: 'assistant',
      source: { kind: 'model', provider: 'scripted', model: 'fixture' }, content: calls },
  } },
  { type: 'tool/call', data: call('settled') },
  { type: 'tool/result', surfaceOp, sourceEventSeqs: [4], data: { ...step, message: result } },
  { type: 'tool/call', data: call('started') },
  { type: 'session/title', data: { title: '在崩溃前写入', messageSeqs: [], source: { kind: 'user' } } },
].map((row, seq) => ({ ...row, seq, time: time + seq }));

function rows(values) {
  return Buffer.from(values.map((value) => JSON.stringify(value) + '\n').join(''));
}

function frame(plain) {
  return zstdCompressSync(plain, { params: { [constants.ZSTD_c_checksumFlag]: 1 } });
}

async function createFixture(root, mode, id, variant = 'torn') {
  const path = await backend(root, mode, async (store) => {
    const writer = await store.create({ version: 4, id: SessionId(id), cwd: workspace, createdAt: time,
      isSeeded: false, delegationDepth: 0 }, { inheritedEventCount: 0 });
    try {
      await writer.append(mode === 'zstd' ? events.slice(0, 6) : events);
    } finally {
      await writer.close();
    }
    return (await store.stat(SessionId(id))).location.path;
  });
  const prefix = await readFile(path);
  const fragment = Buffer.from('{"type":"assistant/attempt"');
  const body = () => Buffer.concat([rows(events.slice(6)), fragment]);
  const invalid = Buffer.from('{"type":"feedback/record"\n');
  let suffix;
  if (mode === 'zstd') {
    if (variant === 'checksum') {
      suffix = frame(rows(events.slice(6)));
      suffix[suffix.length - 1] ^= 0x80;
    } else if (variant === 'complete-invalid') {
      suffix = frame(body());
    } else {
      suffix = frame(body()).subarray(0, -2);
    }
  } else if (variant === 'malformed' || variant === 'committed' || variant === 'retired') {
    const additional = variant === 'committed'
      ? { type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } }
      : variant === 'retired'
        ? { type: 'request/header', data: { header: { system: 'retired' } } }
        : { type: 'feedback/record', data: { text: 'discard from first bad row' } };
    suffix = Buffer.concat([invalid, rows([{ ...additional, seq: events.length + 1, time }])]);
  } else {
    suffix = fragment;
  }
  const torn = Buffer.concat([prefix, suffix]);
  await writeFile(path, torn);
  return { path, prefix, torn };
}

function cliArgs(command, root, id) {
  return [command, '--data-dir', root, '--workspace', workspace, '--session', id];
}

function invoke(exe, args, { status = 0, input } = {}) {
  const result = spawnSync(resolve(exe), args, { encoding: 'utf8', timeout: 20000, input });
  assert.ifError(result.error);
  if (status === 0) assert.equal(result.status, status, result.stderr || result.stdout);
  else assert.notEqual(result.status, 0, result.stdout);
  return status === 0 ? result.stdout.trim() : result.stderr;
}

function history(root, id) {
  return JSON.parse(invoke(cli, cliArgs('history', root, id)));
}

async function originalRead(root, mode, id) {
  return useSession(root, mode, id, 'read', async (handle) => (await handle.read()).events);
}

async function blockReplace(path, use) {
  const holder = spawn(resolve(probe), ['block-replace', path], { stdio: ['pipe', 'pipe', 'inherit'] });
  const exit = once(holder, 'close');
  const lines = createInterface({ input: holder.stdout });
  try {
    assert.equal((await Promise.race([once(lines, 'line'), exit]))[0], 'locked');
    await use();
  } finally {
    lines.close();
    holder.stdin.end();
    assert.equal((await exit)[0], 0);
  }
}

const appended = [{ type: 'session/title', seq: events.length, time: time + events.length,
  data: { title: '修复后追加', messageSeqs: [], source: { kind: 'user' } } }];
const results = [];
for (const mode of ['none', 'zstd']) {
  const root = join(scratch, mode);
  const id = 'tail';
  const fixture = await createFixture(root, mode, id);
  const read = history(root, id);
  assert.equal(read.tail, mode === 'none' ? 'incomplete-record' : 'incomplete-frame');
  assert.deepEqual(read.events, events);
  assert.deepEqual(await originalRead(root, mode, id), events);
  assert.deepEqual(await readFile(fixture.path), fixture.torn);

  const appendArgs = ['append-session', root, workspace, id];
  invoke(probe, appendArgs, { input: '[]' });
  assert.match(invoke(probe, appendArgs, { input: JSON.stringify([{ ...appended[0], seq: 99 }]), status: 1 }),
    /invalid event envelope/);
  assert.deepEqual(await readFile(fixture.path), fixture.torn);
  const entries = await readdir(dirname(fixture.path));
  await blockReplace(fixture.path, async () => {
    invoke(probe, appendArgs, { input: JSON.stringify(appended), status: 1 });
    assert.deepEqual(await readFile(fixture.path), fixture.torn);
    assert.deepEqual(await readdir(dirname(fixture.path)), entries);
  });

  const runArgs = [...cliArgs('run', root, id), '--script', script, '--json', '--', '恢复测试'];
  const output = invoke(cli, runArgs).split('\n').map(JSON.parse);
  const persisted = history(root, id);
  assert.deepEqual(persisted.events.slice(0, events.length), events);
  assert.deepEqual(persisted.events, await originalRead(root, mode, id));
  assert.equal(persisted.tail, 'complete');
  const repairedBytes = await readFile(fixture.path);
  assert.deepEqual(repairedBytes.subarray(0, fixture.prefix.length), fixture.prefix);
  const repairs = output.filter(({ event }) => event?.type === 'tool/result').map(({ event }) => event);
  assert.deepEqual(repairs.map(({ data }) => [data.message.toolCallId, data.error.code]), [
    ['started', 'TOOL_OUTCOME_UNKNOWN'], ['unstarted', 'TOOL_NOT_STARTED'],
  ]);
  assert.deepEqual(repairs[0].sourceEventSeqs, [6]);
  assert.equal(output.some(({ event }) => event?.type === 'tool/call'), false);
  assert.equal(output.find(({ event }) => event?.type === 'turn/end').event.data.reason.kind, 'interrupted');
  assert.equal(output.at(-1).event.data.turn, 2);
  assert.equal(output.at(-1).event.data.reason.kind, 'completed');

  const refusals = mode === 'zstd'
    ? [['checksum', /invalid Zstandard frame/], ['complete-invalid', /complete Zstandard frames/]]
    : [['committed', /corrupt committed history/], ['retired', /retired header.system/]];
  for (const [variant, expected] of refusals) {
    const bad = await createFixture(root, mode, variant, variant);
    assert.match(invoke(cli, cliArgs('history', root, variant), { status: 1 }), expected);
    assert.match(invoke(cli, [...cliArgs('run', root, variant), '--script', script, '--', '拒绝'], { status: 1 }), expected);
    await assert.rejects(originalRead(root, mode, variant));
    assert.deepEqual(await readFile(bad.path), bad.torn);
  }
  if (mode === 'none') {
    const broken = await createFixture(root, mode, 'malformed', 'malformed');
    assert.equal(history(root, 'malformed').tail, 'invalid-final-records');
    assert.deepEqual(await originalRead(root, mode, 'malformed'), events);
    invoke(probe, ['append-session', root, workspace, 'malformed'], { input: JSON.stringify(appended) });
    assert.deepEqual(await originalRead(root, mode, 'malformed'), [...events, ...appended]);
    assert.deepEqual((await readFile(broken.path)).subarray(0, broken.prefix.length), broken.prefix);
  }
  results.push({ mode, prefixEvents: events.length, resumedEvents: persisted.events.length, continuedTurn: 2,
    originalParities: ['read-torn', 'read-after-resume'], preservedImmutablePrefix: true,
    invalidAndEmptyAppendDoNotRepair: true, atomicReplacementFailureRetainsSource: true,
    noToolReplayed: true, recoveryCodes: repairs.map(({ data }) => data.error.code),
    completeMalformedRawSuffixRecovered: mode === 'none' || undefined, refusals: refusals.map(([variant]) => variant) });
}

const benchmarks = [];
const pairs = Number(samples);
assert.ok(Number.isInteger(pairs) && pairs >= 0);
for (const mode of pairs === 0 ? [] : ['none', 'zstd']) {
  const samplesMs = { rust: [], officialNode: [] };
  for (let sample = -1; sample < pairs; sample++) {
    const id = 'bench';
    const roots = { rust: join(scratch, `cold-rust-${mode}-${sample}`),
      officialNode: join(scratch, `cold-node-${mode}-${sample}`) };
    for (const root of Object.values(roots)) await createFixture(root, mode, id);
    for (const engine of sample % 2 === 0 ? ['rust', 'officialNode'] : ['officialNode', 'rust']) {
      const start = performance.now();
      const root = roots[engine];
      if (engine === 'rust') {
        invoke(probe, ['append-session', root, workspace, id], { input: JSON.stringify(appended) });
      } else {
        invoke(process.execPath, [fileURLToPath(import.meta.url), install, '--original-append', root, mode, id, JSON.stringify(appended)]);
      }
      if (sample >= 0) samplesMs[engine].push(performance.now() - start);
    }
    for (const root of Object.values(roots)) assert.deepEqual(await originalRead(root, mode, id), [...events, ...appended]);
  }
  const summary = Object.fromEntries(Object.entries(samplesMs).map(([engine, values]) => {
    const sorted = [...values].sort((left, right) => left - right);
    const middle = Math.floor(sorted.length / 2);
    return [engine, { median: sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2 }];
  }));
  benchmarks.push({ mode, cases: pairs, samplesMs, summary });
}

console.log(JSON.stringify({ baseline, platform: process.platform, node: process.version, results,
  ...(pairs === 0 ? {} : { benchmarkScope: 'cold process open, tail recovery, durable append, and exit', benchmarks }) }, null, 2));
