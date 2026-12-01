import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { chunks, fixtureKey, messagesAnswer, prompt, todoCallId } from './dsh-messages-fixture.mjs';

const [installArg, cliArg, report, pairsArg = '1'] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH installation and release CLI');
const pairs = Number(pairsArg);
assert.ok(Number.isSafeInteger(pairs) && pairs >= 1);
const installation = resolve(installArg);
const cli = resolve(cliArg);
const nodeCli = join(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const require = createRequire(join(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const scratch = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(scratch, { recursive: true });
const root = mkdtempSync(join(scratch, 'dshr-retry-'));
const cwd = join(root, 'workspace');
const home = join(root, 'headless-home');
mkdirSync(cwd);
const session = 'retry';
const normal = { mode: 'normal', maxRetries: 3, backoff: { initialDelayMs: 20, maxDelayMs: 40, jitterRatio: 0 } };
const answer = { stream: 'text' };
const flaky = [
  { status: 429, type: 'rate_limit_error', retryAfter: '0.03' },
  { status: 503, type: 'overloaded_error' },
  { stream: 'todo' },
  { stream: 'todo' },
];
const failureFrame = 'event: error\ndata: {"type":"error","error":{"type":"overloaded_error"}}\n\n';
const start = 'event: message_start\ndata: {"type":"message_start","message":{"id":"msg_empty","type":"message","role":"assistant","usage":{"input_tokens":7,"output_tokens":0}}}\n\n';
const empty = start + 'event: message_delta\ndata: {"type":"message_delta","delta":{"stop_reason":"end_turn"}}\n\n' +
  'event: message_stop\ndata: {"type":"message_stop"}\n\n';
const errors = [];
let exchange;
const server = createServer(async (request, reply) => {
  try {
    const startedAt = performance.now();
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    let raw = '';
    request.setEncoding('utf8');
    for await (const part of request) raw += part;
    const input = JSON.parse(raw);
    assert.equal(input.model, 'deepseek-flash');
    const record = exchange.responses[exchange.times.length];
    exchange.times.push(startedAt);
    assert.ok(record, 'unexpected retry request');
    record.checkInput?.(input);
    if (record.status) {
      const headers = { 'Content-Type': 'application/json' };
      if (record.retryAfter !== undefined) headers['Retry-After'] = record.retryAfter;
      reply.writeHead(record.status, headers).end(JSON.stringify({
        type: 'error', error: { type: record.type, message: record.message ?? 'Synthetic provider failure.' },
      }));
    } else {
      reply.writeHead(200, { 'Content-Type': 'text/event-stream' });
      if (record.raw !== undefined) reply.end(record.raw);
      else {
        const response = messagesAnswer(input, record.stream, cwd);
        reply.end(record.failBeforeFinish
          ? response.slice(0, response.indexOf('event: message_delta')) + failureFrame
          : response);
      }
    }
  } catch (error) {
    errors.push(String(error));
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_TELEMETRY_MODE: 'DISABLED', DEEPSEEK_API_KEY: fixtureKey,
  DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}` });
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const options = data => ['--data-dir', data, '--session', session];
const inspect = args => {
  const result = spawnSync(cli, args, { cwd, env, encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
};
const history = data => {
  const sessions = inspect(['list', '--data-dir', data]);
  assert.equal(sessions.length, 1);
  return inspect(['history', '--data-dir', data, '--session', sessions[0].header.id]).events;
};
const write = (path, data) => writeFileSync(path, JSON.stringify(data));

async function execute(kind, label, responses, settings = {}) {
  const { policy = normal, status = 0, data = join(root, label), flags = [], disable = false,
    resume = false, expectedText = status === 0 ? chunks.join('') : '' } = settings;
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  write(patch, [
    { id: 'session-title-llm', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off', ...(policy && { retryPolicy: policy }) } },
    ...(disable ? [{ id: 'llm-retry', disabled: true }] : []),
  ]);
  write(profile, { dataDir: data, dshInstall: installation, dshProfile: { name: 'headless', home, patches: [patch] } });
  const rust = kind === 'rust';
  const exe = rust ? cli : process.execPath;
  const args = rust
    ? ['run', '--profile', profile, '--workspace', cwd, '--session', session, '--allow-tool', 'todo_write', ...flags, '--', prompt]
    : [nodeCli, '--profile', 'headless', '--patch', patch, ...(resume ? ['--session-id', session] : []), prompt];
  exchange = { responses, times: [] };
  let stdout = '', stderr = '';
  const start = performance.now();
  const child = spawn(meter || exe, meter ? [exe, ...args] : args, { cwd, env, timeout: 55000, stdio: ['ignore', 'pipe', 'pipe'] });
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [actual, signal] = await once(child, 'close');
  const end = performance.now();
  assert.equal(actual, status, `${label} in ${root} (${signal})\n${stdout}\n${stderr}\n${errors.join('\n')}`);
  assert.equal(stdout.trim(), expectedText);
  assert.ok(!stderr.includes(fixtureKey));
  assert.equal(exchange.times.length, responses.length, label);
  assert.deepEqual(errors, []);
  const tree = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  const sample = { totalMs: end - start, firstRequestMs: exchange.times[0] - start,
    retryGapsMs: exchange.times.slice(1, 3).map((time, i) => time - exchange.times[i]),
    ...(tree && { tree: JSON.parse(tree.slice('DSHR_PROCESS_TREE '.length)) }) };
  const events = history(data);
  assert.ok(!JSON.stringify(events).includes(fixtureKey));
  return { sample, events, data };
}

const retryData = (events, kind = 'llm/retry') => events.filter(event => event.type === kind).map(event => event.data);
const classification = events => events.findLast(event => event.type === 'turn/end').data.reason.error?.code;
function verifySuccess({ events }) {
  const retries = retryData(events);
  const starts = retryData(events, 'llm/retry-started');
  const openings = events.filter(event => event.type === 'request/header');
  assert.equal(openings.length, 1);
  assert.equal(openings[0].data.reason, 'initial');
  assert.ok(openings[0].seq < events.find(event => event.type === 'assistant/attempt').seq);
  assert.deepEqual(retries.map(event => [event.turn, event.step, event.retry, event.failure.code, event.failure.status, event.delayMs]),
    [[1, 1, 1, 'RATE_LIMIT', 429, 30], [1, 1, 2, 'SERVER', 503, 40]]);
  assert.equal(retries[0].failure.providerRetryAfterMs, 30);
  assert.deepEqual(new Set(retries.map(event => event.retryId)).size, 1);
  for (const field of ['turn', 'step', 'retry', 'retryId']) {
    assert.deepEqual(starts.map(started => started[field]), retries.map(scheduled => scheduled[field]));
  }
  const key = JSON.stringify(['normal', 3, ['EMPTY_RESPONSE', 'RATE_LIMIT', 'SERVER', 'TIMEOUT', 'TRANSPORT'], 20, 40, 0]);
  assert.ok(retries.every(event => event.policyKey === key && event.provider === 'deepseek-official' && event.maxRetries === 3));
  const timeline = events.map(event => event.type).filter(type => ['assistant/attempt', 'llm/retry',
    'llm/retry-started', 'tool/call', 'todo/write', 'tool/result'].includes(type));
  assert.deepEqual(timeline, ['assistant/attempt', 'llm/retry', 'llm/retry-started', 'assistant/attempt',
    'llm/retry', 'llm/retry-started', 'tool/call', 'todo/write', 'tool/result']);
  assert.equal(events.find(event => event.type === 'tool/call').data.callId, todoCallId);
}

const samples = [];
try {
  let lastRust;
  const warmups = pairs > 1 ? 2 : 0;
  for (let index = 0; index < warmups + pairs; index += 1) {
    const pair = {};
    for (const kind of index % 2 === 0 ? ['rust', 'headless'] : ['headless', 'rust']) {
      const result = await execute(kind, kind + '-' + index, flaky);
      verifySuccess(result);
      pair[kind] = result.sample;
      if (kind === 'rust') lastRust = result;
    }
    if (index >= warmups) samples.push(pair);
  }
  const exported = join(root, 'exported');
  inspect(['export-headless', ...options(lastRust.data), '--output-data-dir', exported]);
  const resumed = await execute('headless', 'original-resume', [answer], { data: exported, resume: true });
  assert.deepEqual(retryData(resumed.events), retryData(lastRust.events));
  const changes = resumed.events.filter(event => event.type === 'developer/message')
    .flatMap(event => event.data.message.content).filter(block => block.type.startsWith('tool-'));
  assert.ok(changes.some(block => block.toolName !== 'count_chars' && block.toolName !== 'todo_write'));
  const returned = await execute('rust', 'rust-resume', [{ ...answer, checkInput: input => {
    const projected = input.messages.filter(message => message.role === 'system')
      .flatMap(message => message.content).filter(block => block.type.startsWith('tool_'));
    assert.deepEqual(projected, []);
    assert.deepEqual(input.tools.map(tool => tool.name), ['count_chars', 'todo_write']);
  } }], { data: exported });
  assert.deepEqual(returned.events.slice(0, resumed.events.length), resumed.events);
  assert.equal(returned.events.findLast(event => event.type === 'request/header').data.startsSeries, true);
  assert.equal(returned.events.at(-1).data.turn, 3);

  const serverBusy = flaky[1];
  const defaults = await execute('rust', 'default', [serverBusy, answer], { policy: null });
  const [defaultRetry] = retryData(defaults.events);
  assert.equal(defaultRetry.maxRetries, 5);
  assert.ok(defaultRetry.delayMs >= 450 && defaultRetry.delayMs <= 550);
  const exhausted = await execute('rust', 'exhausted', [serverBusy, serverBusy], { policy: { ...normal, maxRetries: 1 }, status: 1 });
  assert.equal(classification(exhausted.events), 'SERVER');
  assert.equal(retryData(exhausted.events).length, 1);
  const distant = await execute('rust', 'too-long', [{ ...flaky[0], retryAfter: '3' }], { status: 1 });
  assert.equal(classification(distant.events), 'RATE_LIMIT');
  assert.equal(retryData(distant.events).length, 0);
  const date = await execute('rust', 'date-header', [{ ...flaky[0], retryAfter: new Date(Date.now() + 10000).toUTCString() }], { status: 1 });
  assert.ok(date.events.at(-1).data.reason.error.providerRetryAfterMs > 40);
  const always = await execute('rust', 'always', [{ ...flaky[0], retryAfter: '3' }, answer], {
    policy: { ...normal, mode: 'always' },
  });
  assert.equal(retryData(always.events)[0].delayMs, 20);
  assert.equal(retryData(always.events)[0].maxRetries, undefined);
  const cancelled = await execute('rust', 'cancelled', [serverBusy], {
    policy: { mode: 'always', backoff: { initialDelayMs: 7000, maxDelayMs: 7000, jitterRatio: 0 } },
    flags: ['--cancel-after-ms', '1200'], status: 130,
  });
  assert.equal(retryData(cancelled.events).length, 1);
  assert.equal(retryData(cancelled.events, 'llm/retry-started').length, 0);
  assert.equal(cancelled.events.at(-1).data.reason.kind, 'aborted');

  for (const [label, response, code] of [
    ['auth', { status: 401, message: fixtureKey }, 'AUTH'],
    ['quota', { status: 429, message: 'Insufficient balance ' + fixtureKey }, 'QUOTA'],
    ['closed', { raw: start }, 'STREAM_CLOSED'],
    ['disabled', serverBusy, 'SERVER'],
  ]) {
    const result = await execute('rust', label, [response], { status: 1, disable: label === 'disabled' });
    assert.equal(classification(result.events), code);
    assert.equal(retryData(result.events).length, 0);
  }
  for (const [label, raw, code] of [['sse', failureFrame, 'SERVER'], ['empty', empty, 'EMPTY_RESPONSE']]) {
    const result = await execute('rust', label, [{ raw }, answer]);
    assert.equal(retryData(result.events)[0].failure.code, code);
  }
  const failedTool = await execute('rust', 'unfinished-tool', [
    { stream: 'todo', failBeforeFinish: true }, { stream: 'todo' }, { stream: 'todo' },
  ]);
  assert.deepEqual(retryData(failedTool.events).map(event => event.failure.code), ['SERVER']);
  assert.deepEqual(failedTool.events.filter(event => event.type === 'tool/call').map(event => event.data.callId), [todoCallId]);
  const partial = start +
    'event: content_block_start\ndata: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Visible once."}}\n\n' + failureFrame;
  const visible = await execute('rust', 'visible', [{ raw: partial }], { status: 1, expectedText: 'Visible once.' });
  assert.equal(classification(visible.events), 'SERVER');
  assert.equal(retryData(visible.events).length, 0);
  assert.ok(visible.events.some(event => event.type === 'assistant/attempt'));
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}

const quantile = (values, fraction) => values.sort((a, b) => a - b)[Math.ceil(values.length * fraction) - 1];
const distribution = values => ({ p50: quantile(values, 0.5), p95: quantile(values, 0.95) });
const statistics = Object.fromEntries(['rust', 'headless'].map(kind => [kind, {
  totalMs: distribution(samples.map(pair => pair[kind].totalMs)),
  firstRequestMs: distribution(samples.map(pair => pair[kind].firstRequestMs)),
  retryGapsMs: [0, 1].map(i => distribution(samples.map(pair => pair[kind].retryGapsMs[i]))),
  ...(meter && {
    cpuMs: distribution(samples.map(pair => pair[kind].tree.userCpuMs + pair[kind].tree.kernelCpuMs)),
    peakCommitBytes: distribution(samples.map(pair => pair[kind].tree.peakCommitBytes)),
  }),
}]));
const output = JSON.stringify({
  upstreamVersion: version, upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: arch(), os: release(), cpu: cpus()[0]?.model,
  cliSha256: createHash('sha256').update(readFileSync(cli)).digest('hex'),
  workload: 'Fresh CLI process, 429 with Retry-After 30 ms, 503 with local backoff 40 ms, todo_write, final text',
  successfulToolCallsPerRun: 1, verifiedHeadlessResumeAndRustReturn: true,
  reusedOpeningHeaderAcrossRetries: true, toolRegistryRebuildOnReturn: true,
  covered: ['default-policy', 'normal-exhaustion', 'retry-after-cap', 'retry-after-http-date', 'always-mode', 'cancellation',
    'auth-redaction', 'quota-redaction', 'stream-closed', 'disabled', 'sse-error', 'empty', 'unfinished-tool', 'visible-partial'],
  pairs, warmupsPerCli: pairs > 1 ? 2 : 0, statistics, samples,
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
