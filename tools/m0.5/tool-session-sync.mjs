import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const [installArg, fullArg, currentArg, count = '21', report] = process.argv.slice(2);
assert.ok(installArg && fullArg && currentArg, 'pass DSH install, baseline dshr and current dshr');
const install = resolve(installArg);
const binaries = { full: resolve(fullArg), current: resolve(currentArg) };
const pairs = Number(count);
assert.ok(Number.isInteger(pairs) && pairs > 0);
const root = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(root, { recursive: true });
const scratch = await mkdtemp(join(root, 'dshr-tool-session-sync-'));
const require = createRequire(join(install, 'package.json'));
const load = name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const [{ Context }, { default: SessionStore }, persistence] = await Promise.all([
  load('cordis'), load('dsh-session'), load('dsh-session-persistence-jsonl'),
]);

const workspace = join(scratch, 'workspace');
await mkdir(workspace);
const id = 'tool-sync-fixture';
const timestamp = 1795924800000;
const header = { type: 'session', id, version: 4, cwd: workspace, createdAt: timestamp, isSeeded: false, delegationDepth: 0 };
const todoLists = [
  [{ content: 'Read the active session', status: 'in_progress' }],
  [{ content: 'Duplicate task', status: 'pending' }, { content: 'Duplicate task', status: 'pending' }],
  [{ content: 'Read the active session', status: 'completed' }, { content: 'Check the result 😀', status: 'in_progress' }],
  [{ content: 'Check the result 😀', status: 'completed' }],
];
const script = join(scratch, 'script.json');
const scriptedCalls = lists => lists.map(todos => ({ name: 'todo_write', arguments: { todos } }));
await writeFile(script, JSON.stringify([
  { calls: scriptedCalls(todoLists.slice(0, 2)) },
  { calls: scriptedCalls(todoLists.slice(2)) },
  { text: ['Verified.'] },
]));

function generate(turns, repeats) {
  const events = [];
  const add = (type, data, extra = {}) => events.push({ type, seq: events.length, time: timestamp + events.length, data, ...extra });
  for (let turn = 1; turn <= turns; turn++) {
    const step = { turn, step: 1 };
    add('turn/start', { turn });
    add('step/start', step);
    add('user/message', { id: `user-${turn}`, role: 'user', source: { kind: 'user' },
      content: [{ type: 'text', text: `历史问题 ${turn}` }] }, { surfaceOp: 'append' });
    add('assistant/message', { ...step, stream: [], message: { id: `assistant-${turn}`, role: 'assistant',
      source: { kind: 'model', provider: 'fixture', model: 'test' },
      content: [{ type: 'text', text: (`第 ${turn} 轮历史，验证工具 IPC 和序号。😀 `).repeat(repeats) }] } }, { surfaceOp: 'append' });
    add('step/end', step);
    add('turn/end', { turn, reason: { kind: 'completed' } });
  }
  return events;
}

async function seed(directory, events) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root: directory, compression: 'zstd' });
    const { type: _type, ...meta } = header;
    const writer = await context.sessionPersistence.create(meta);
    try {
      for (let index = 0; index < events.length; index += 100) await writer.append(events.slice(index, index + 100));
    } finally {
      await writer.close();
    }
  } finally {
    await context.fiber.dispose();
  }
}

async function sample(binary, directory, seedEvents, verifyLog) {
  const args = ['--session', id, '--data-dir', directory, '--workspace', workspace];
  const start = performance.now();
  const child = spawn(binary, ['run', ...args, '--dsh-install', install, '--script', script,
    '--dsh-tools', '--allow-tool', 'todo_write', '--json', '--', 'Verify unchanged history.'], { stdio: ['ignore', 'pipe', 'pipe'], timeout: 45_000 });
  const done = once(child, 'close');
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', data => { stderr += data; });
  let toolStarted;
  const toolMs = [];
  const emitted = [];
  const output = createInterface({ input: child.stdout });
  for await (const line of output) {
    const now = performance.now();
    const notification = JSON.parse(line);
    if (notification.type !== 'committed') continue;
    assert.equal(notification.session, id);
    const event = notification.event;
    emitted.push(event);
    if (event.type === 'tool/call') toolStarted = now;
    if (event.type === 'tool/result') {
      assert.ok(toolStarted !== undefined);
      toolMs.push(now - toolStarted);
      toolStarted = undefined;
    }
  }
  const [code] = await done;
  const exitMs = performance.now() - start;
  assert.equal(code, 0, stderr);
  assert.equal(toolMs.length, 4);
  assert.equal(emitted[0].seq, seedEvents.length);
  for (const [index, event] of emitted.entries()) assert.equal(event.seq, seedEvents.length + index);
  const calls = emitted.filter(event => event.type === 'tool/call');
  const results = emitted.filter(event => event.type === 'tool/result');
  assert.deepEqual(emitted.filter(event => event.type === 'todo/write').map(event => event.data.todos), [todoLists[0], todoLists[2], todoLists[3]]);
  for (const [index, result] of results.entries()) {
    assert.deepEqual(result.sourceEventSeqs, [calls[index].seq]);
    assert.equal(result.data.message.isError, index === 1);
    assert.equal(result.seq - calls[index].seq, index === 1 ? 1 : 2);
  }
  let logicalPayload;
  if (verifyLog) {
    const result = spawnSync(binary, ['history', ...args, '--dsh-install', install, '--persistence', 'dsh'],
      { encoding: 'utf8', timeout: 30_000, maxBuffer: 32 * 1024 * 1024 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    const read = JSON.parse(result.stdout);
    assert.deepEqual(read.header, header);
    assert.deepEqual(read.events.slice(0, seedEvents.length), seedEvents);
    assert.deepEqual(read.events.slice(seedEvents.length), emitted);
    logicalPayload = {
      full: calls.map(call => Buffer.byteLength(JSON.stringify({ header, events: read.events.slice(0, call.seq + 1),
        callId: call.data.callId, arguments: call.data.arguments, generation: 1 }))),
      incremental: calls.map((call, index) => {
        const fromSeq = index ? results[index - 1].seq : 0;
        return Buffer.byteLength(JSON.stringify({ session: id, header: fromSeq ? null : header, fromSeq,
          events: read.events.slice(fromSeq, call.seq + 1), callId: call.data.callId, arguments: call.data.arguments, generation: 1 }));
      }),
    };
  }
  return { exitMs, toolMs, logicalPayload };
}

function quantiles(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const at = fraction => sorted[Math.ceil(fraction * sorted.length) - 1];
  return { p50: at(0.5), p95: at(0.95) };
}

const results = [];
for (const [name, turns, repeats] of [['short', 10, 8], ['long', 1000, 160]]) {
  const events = generate(turns, repeats);
  const fixture = join(scratch, name, 'seed');
  await seed(fixture, events);
  const comparisons = [];
  let logicalPayloadBytes;
  for (let index = -2; index < pairs; index++) {
    const measurements = {};
    for (const implementation of index % 2 === 0 ? ['full', 'current'] : ['current', 'full']) {
      const directory = join(scratch, name, `${index}-${implementation}`);
      await cp(fixture, directory, { recursive: true });
      measurements[implementation] = await sample(binaries[implementation], directory, events, index === -1);
    }
    if (index === -1) logicalPayloadBytes = { full: measurements.full.logicalPayload.full, incremental: measurements.current.logicalPayload.incremental };
    if (index >= 0) comparisons.push(measurements);
  }
  const summary = Object.fromEntries(Object.keys(binaries).map(name => {
    const read = comparisons.map(pair => pair[name]);
    return [name, { exitMs: quantiles(read.map(row => row.exitMs)), firstToolMs: quantiles(read.map(row => row.toolMs[0])),
      nextToolsMs: quantiles(read.flatMap(row => row.toolMs.slice(1))) }];
  }));
  results.push({ name, turns, events: events.length, initialEventsJsonBytes: Buffer.byteLength(JSON.stringify(events)),
    logicalPayloadBytes, comparisons, summary });
}

const output = `${JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', platform: process.platform, arch: process.arch,
  node: process.version, warmups: 2, pairs, fourCallsAcrossTwoStepsIncludingRejection: true, originalBackendReadbackSamples: 4,
  scope: 'normal CLI, scripted model, elapsed from committed tool/call to committed tool/result; process time includes host startup and teardown',
  payloadDefinition: 'logical JSON tool request bytes reconstructed from verified session events before transport framing or chunk escaping',
  results }, null, 2)}\n`;
if (report) await writeFile(resolve(report), output);
process.stdout.write(output);
