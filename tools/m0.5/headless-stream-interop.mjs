import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer, reasoningPieces } from '../m0.2/dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, count = '1'] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH install and the candidate CLI');
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-headless', 'dsh-llm', 'dsh-llm-deepseek-api-key']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 1);
const warmups = trials > 1 ? 2 : 0;
const pauseMs = Number(process.env.DSHR_BENCH_PAUSE_MS ?? '125');
assert.ok(Number.isSafeInteger(pauseMs) && pauseMs >= 0);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const root = await mkdtemp(join(parent, 'dshr-headless-stream-'));
const workspace = join(root, 'workspace');
const otherWorkspace = join(root, 'other');
const home = join(root, 'home');
await Promise.all([mkdir(workspace), mkdir(otherWorkspace)]);
const stockCli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const task = 'Verify the streamed session 中文 😀.';
const nextTask = 'Resume the streamed session.';
const longAnswer = '试用😀'.repeat(1300);
const answer = chunks.join('');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DSHR_BENCH_IPC: '1' });
const noPath = Object.fromEntries(Object.entries(env).filter(([name]) => name.toLowerCase() !== 'path'));
noPath.Path = '';
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
let receiver;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    receiver.requests.push({ at: performance.now(), body });
    let response = messagesAnswer(body, receiver.tool ? 'directory' : 'text', workspace,
      receiver.thinking, receiver.prompt);
    if (receiver.cacheReadTokens !== undefined) {
      response = response.replace('"input_tokens":7', '"input_tokens":7,"cache_read_input_tokens":' + receiver.cacheReadTokens);
    }
    if (receiver.long) response = response.replace(chunks[0], longAnswer).replace(chunks[1], '');
    if (receiver.maxTokens) response = response.replace('end_turn', 'max_tokens');
    if (receiver.failure) {
      reply.writeHead(400, { 'Content-Type': 'application/json' })
        .end(JSON.stringify({ type: 'error', error: { type: 'invalid_request_error', message: 'synthetic request error' } }));
    } else {
      reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
    }
  } catch (error) {
    receiver.errors.push(error.message);
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
env.DEEPSEEK_BASE_URL = noPath.DEEPSEEK_BASE_URL = 'http://127.0.0.1:' + server.address().port;

function inspect(args) {
  const result = spawnSync(cli, args, { cwd: workspace, env: noPath, timeout: 20_000,
    encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}

async function run(label, settings = {}) {
  const { stock = false, data = join(root, label), prompt = task, sessionId, tool = false,
    thinking = false, long = false, maxTokens = false, failure = false, cacheReadTokens,
    code = 0, expectedRequests = tool ? 2 : 1,
    cwd = workspace, stdin, taskArgs = stdin === undefined ? ['--', prompt] : [], extra = [], plain = false,
    old = false, script, measure = false } = settings;
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { reasoningEffort: thinking ? 'low' : 'off' } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install, dshProfile: {
    name: 'headless', home, patches: [patch],
  } }));
  const flags = [
    ...(sessionId !== undefined ? [old ? '--session' : '--session-id', sessionId] : []),
    ...(!plain ? ['--json'] : []),
  ];
  const args = stock ? [stockCli, '--profile', 'headless', '--patch', patch, ...flags, ...extra, ...taskArgs]
    : [old ? 'run' : 'headless', '--profile', profile, ...flags,
      ...(tool ? ['--allow-tool', 'working_directory'] : []),
      ...(script ? ['--script', script] : []), ...extra, ...taskArgs];
  receiver = { requests: [], errors: [], prompt, tool, thinking, long, maxTokens, failure, cacheReadTokens };
  const program = stock ? process.execPath : cli;
  const wrapper = measure && meter;
  const start = performance.now();
  const child = spawn(wrapper || program, wrapper ? [program, ...args] : args,
    { cwd, env: stock ? env : noPath, timeout: 55_000, stdio: ['pipe', 'pipe', 'pipe'] });
  child.stdin.on('error', error => { if (error.code !== 'EPIPE') receiver.errors.push(error.message); });
  child.stdin.end(stdin ?? '');
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [exit, signal] = await once(child, 'close');
  const end = performance.now();
  assert.equal(exit, code, `${label} in ${root} (${signal})\n${stderr}\n${receiver.errors.join('\n')}`);
  assert.deepEqual(receiver.errors, [], label);
  assert.equal(receiver.requests.length, expectedRequests, label);
  if (!stock) assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
  assert.ok(!stdout.includes(fixtureKey) && !stderr.includes(fixtureKey));
  const lines = stdout.trimEnd().split('\n').filter(Boolean);
  const projected = plain ? [] : lines.map(line => JSON.parse(line));
  for (const [i, record] of projected.entries()) {
    if (record.type !== 'final' && !old) assert.ok(Buffer.byteLength(lines[i]) + 1 <= 32768);
  }
  const tree = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (wrapper) assert.ok(tree, stderr);
  return { projected, data, stdout, stderr, totalMs: end - start,
    firstMs: receiver.requests[0]?.at - start, ...(tree && { tree: JSON.parse(tree.slice('DSHR_PROCESS_TREE '.length)) }) };
}

function normalized(projected) {
  const { sessionId } = projected[0];
  return projected.map(record => record.sessionId === sessionId ? { ...record, sessionId: '(session)' } : record);
}

function check(result, expectedAnswer, expectedTurn, reason = 'completed') {
  const { projected, data } = result;
  const id = projected[0].sessionId;
  assert.match(id, /^session-[0-9a-f-]{36}$/);
  assert.deepEqual(projected[0], { type: 'session', sessionId: id, cwd: workspace });
  assert.deepEqual(projected.find(event => event.phase === 'turn_start'),
    { type: 'status', phase: 'turn_start', turn: expectedTurn });
  const final = projected.at(-1);
  assert.equal(final.type, 'final');
  assert.equal(final.sessionId, id);
  assert.equal(final.text, expectedAnswer);
  assert.equal(final.reason.kind, reason);
  const log = inspect(['history', '--data-dir', data, '--session', id]);
  assert.equal(log.events.at(-1).type, 'turn/end');
  assert.deepEqual(final.reason, log.events.at(-1).data.reason);
  const user = log.events.findLast(event => event.type === 'user/message' && event.data.source.kind === 'user');
  const persisted = user.data.content[0].text;
  return { id, persisted, events: log.events };
}

const samples = [];
try {
  const fixture = { tool: true, thinking: true, stdin: task, taskArgs: ['-'] };
  const official = await run('official', { ...fixture, stock: true });
  const native = await run('native', fixture);
  const a = check(official, answer, 1);
  const b = check(native, answer, 1);
  assert.equal(a.persisted, task);
  assert.equal(b.persisted, task);
  assert.deepEqual(normalized(native.projected), normalized(official.projected));
  assert.equal(native.projected.find(event => event.type === 'thinking').text, reasoningPieces.join(''));
  assert.equal(native.projected.find(event => event.type === 'tool_call').tool, 'working_directory');
  assert.equal(native.projected.find(event => event.type === 'tool_result').result, workspace);

  const resumedNative = await run('native-resume', { data: official.data, sessionId: a.id, prompt: nextTask, stdin: nextTask });
  const resumedOfficial = await run('official-resume', { data: native.data, sessionId: b.id, prompt: nextTask, stock: true });
  for (const [result, before] of [[resumedNative, a], [resumedOfficial, b]]) {
    const after = check(result, answer, 2);
    assert.equal(after.id, before.id);
    assert.equal(after.persisted, nextTask);
    assert.deepEqual(after.events.slice(0, before.events.length), before.events);
    assert.equal(result.projected.filter(event => event.phase === 'turn_start').length, 1);
  }
  assert.deepEqual(normalized(resumedNative.projected), normalized(resumedOfficial.projected));
  const plain = await run('plain', { plain: true, taskArgs: ['Verify', 'the', 'streamed', 'session', '中文', '😀.'] });
  assert.equal(plain.stdout, answer + '\n');
  const old = await run('old', { old: true, sessionId: 'old-json' });
  assert.ok(old.projected.some(event => event.type === 'text' && event.session === 'old-json'));
  assert.ok(old.projected.some(event => event.type === 'committed'));

  for (const stock of [false, true]) {
    const absent = await run(stock ? 'official-unknown' : 'native-unknown', {
      stock, sessionId: 'unknown', expectedRequests: 0, code: 1 });
    const [error] = absent.projected;
    assert.equal(absent.projected.length, 1);
    assert.equal(error.type, 'error');
    assert.match(error.message, /unknown.+does not exist/);
    assert.deepEqual(inspect(['list', '--data-dir', absent.data]), []);
  }
  const wrong = await run('wrong-cwd', { data: native.data, sessionId: b.id, cwd: otherWorkspace, expectedRequests: 0, code: 1 });
  assert.match(wrong.projected[0].message, /was recorded in/);
  assert.deepEqual(inspect(['history', '--data-dir', native.data, '--session', b.id]).events,
    check(resumedOfficial, answer, 2).events);
  await withDshHistory(install, native.data, 'zstd', async store => {
    const writer = await store.open(b.id, 'write');
    try {
      const busy = await run('busy', { data: native.data, sessionId: b.id, code: 1, expectedRequests: 0 });
      assert.match(busy.projected[0].message, /already has a writer/);
    } finally {
      await writer.close();
    }
  });
  const unadoptable = join(root, 'unadoptable');
  const priorTurn = completedTextHistory(1);
  await withDshHistory(install, unadoptable, 'none', async store => {
    for (const [id, origin] of [
      ['preset', { agentPreset: 'desktop' }],
      ['malformed-preset', { agentPreset: 'fixture' }],
      ['subagent', { origin: 'subagent', delegationDepth: 1 }],
    ]) {
      const writer = await store.create({ id, cwd: workspace, version: 4, createdAt: historyTime,
        isSeeded: false, delegationDepth: 0, ...origin });
      try {
        await writer.append(priorTurn);
      } finally {
        await writer.close();
      }
    }
  });
  const corruptPath = inspect(['stat', '--data-dir', unadoptable, '--session', 'malformed-preset']).location.path;
  const rawLog = await readFile(corruptPath, 'utf8');
  const headerEnd = rawLog.indexOf('\n');
  assert.ok(headerEnd > 0);
  const corruptLog = JSON.stringify({ ...JSON.parse(rawLog.slice(0, headerEnd)), agentPreset: 42 }) + rawLog.slice(headerEnd);
  await writeFile(corruptPath, corruptLog);
  for (const [id, reason] of [
    ['preset', /runs under agent preset/],
    ['malformed-preset', /invalid legacy session metadata/],
    ['subagent', /subagent session/],
  ]) {
    const rejected = await run(id, { data: unadoptable, sessionId: id, code: 1, expectedRequests: 0 });
    assert.match(rejected.projected[0].message, reason);
    if (id !== 'malformed-preset') {
      assert.deepEqual(inspect(['history', '--data-dir', unadoptable, '--session', id]).events, priorTurn);
    }
  }
  assert.equal(await readFile(corruptPath, 'utf8'), corruptLog);
  for (const [label, settings, regex] of [
    ['bad-option', { extra: ['--does-not-exist'] }, /unexpected argument/],
    ['blank-task', { stdin: ' \n' }, /a task is required/],
    ['stdin-among-words', { taskArgs: ['--', '-', 'extra'] }, /only task argument/],
  ]) {
    const result = await run(label, { ...settings, code: 1, expectedRequests: 0 });
    assert.equal(result.projected[0].type, 'error');
    assert.match(result.projected[0].message, regex);
  }
  const large = await run('long', { long: true });
  check(large, longAnswer, 1);
  const bounded = large.projected.find(event => event.type === 'text');
  assert.equal(bounded.truncated, true);
  assert.ok(longAnswer.startsWith(bounded.text) && Buffer.byteLength(bounded.text) <= 8192);
  const boundsScript = join(root, 'bounds-model.json');
  const deep = Array.from({ length: 65 }).reduce(value => [value], 'Beyond the depth cap.');
  await writeFile(boundsScript, JSON.stringify([
    { calls: [
      { name: 'count_chars', arguments: { text: '😀', deep } },
      { name: 'count_chars', arguments: Object.fromEntries(Array.from({ length: 5 },
        (_, index) => ['field' + index, '字'.repeat(3000)])) },
    ] },
    { text: [answer] },
  ]));
  const bounds = await run('bounds', { script: boundsScript, expectedRequests: 0, extra: ['--allow-tool', 'count_chars'] });
  const [depth, wholeLine] = bounds.projected.filter(event => event.type === 'tool_call');
  assert.equal(depth.truncated, true);
  assert.match(JSON.stringify(depth.input.deep), /\[truncated: depth\]/);
  assert.deepEqual(wholeLine, { type: 'tool_call', callId: wholeLine.callId, tool: 'count_chars', truncated: true });
  const zero = await run('reported-zero', { cacheReadTokens: 0 });
  const zeroUsage = zero.projected.find(event => event.phase === 'step_end').usage;
  assert.deepEqual(zeroUsage, { inputTokens: 7, outputTokens: 3, totalTokens: 10, cacheReadTokens: 0 });
  assert.deepEqual(check(zero, answer, 1).events.find(event => event.type === 'assistant/message').data.usage, zeroUsage);
  const cutoff = await run('max-tokens', { maxTokens: true, code: 1 });
  check(cutoff, answer, 1, 'max-tokens');
  const failure = await run('model-failure', { failure: true, code: 1 });
  check(failure, '', 1, 'error');
  assert.equal(failure.projected.some(record => record.type === 'error'), false);
  const slow = join(root, 'slow.json');
  const partial = 'Partial answer received before cancellation.';
  await writeFile(slow, JSON.stringify([{ text: [partial, 'Not reached.'], delay_ms: 1800 }]));
  const cancelled = await run('cancelled', { script: slow, extra: ['--cancel-after-ms', '500'], code: 1, expectedRequests: 0 });
  check(cancelled, partial, 1, 'aborted');
  assert.equal(cancelled.projected.find(event => event.type === 'text').text, partial);
  assert.equal(cancelled.projected.find(event => event.phase === 'step_end').usage, undefined);

  for (let i = 0; i < warmups + trials; i++) {
    const pair = {};
    for (const kind of i % 2 ? ['official', 'rust'] : ['rust', 'official']) {
      if (pauseMs) await setTimeout(pauseMs);
      const result = await run('benchmark-' + kind + '-' + i, { ...fixture, stock: kind === 'official', measure: true });
      assert.deepEqual(normalized(result.projected), normalized(official.projected));
      pair[kind] = { totalMs: result.totalMs, firstMs: result.firstMs, ...(result.tree && { tree: result.tree }) };
    }
    if (i >= warmups) samples.push(pair);
  }
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
const quantile = (values, p) => values.toSorted((a, b) => a - b)[Math.ceil(values.length * p) - 1];
const summaries = Object.fromEntries(['rust', 'official'].map(kind => [kind, Object.fromEntries(
  ['totalMs', 'firstMs', ...(meter ? ['peakCommitBytes'] : [])].map(key => {
    const series = samples.map(sample => key === 'peakCommitBytes' ? sample[kind].tree[key] : sample[kind][key]);
    return [key, { p50: quantile(series, .5), p95: quantile(series, .95) }];
  }))]));
const output = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  node: process.version, platform: process.platform, arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model,
  workload: 'Cold headless JSON output with the same stdin, thinking, one working_directory call and fixed localhost Messages SSE. Agent instructions and automatic titles are disabled in both profiles.',
  explicitAndImplicitStdin: true, positionalWords: true, durableStreamMatchesOfficial: true,
  twoWayAdoptionPreservesLog: true, missingAndWrongWorkspaceRejected: true,
  existingWriterPresetAndSubagentRejected: true, missingAndExplicitZeroCacheUsageDistinguished: true,
  ordinaryAndLosslessOversizeOutput: true, errorsAndCancelledOutcomes: true,
  legacyRunJsonPreserved: true, rustWithEmptyPath: true,
  trials, warmups, pauseMs, summaries, samples,
}, null, 2) + '\n';
if (report) await writeFile(resolve(report), output);
process.stdout.write(output);
