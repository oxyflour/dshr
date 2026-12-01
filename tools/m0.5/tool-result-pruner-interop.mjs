import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, mode = 'baseline', count = '21'] = process.argv.slice(2);
assert.ok(installArg && cliArg && report);
assert.ok(['baseline', 'native', 'bench', 'headless-bench', 'live'].includes(mode));
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0 && trials % 2 === 1);
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const processTree = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const require = createRequire(join(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const load = name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
for (const name of ['dsh-compaction-tool-result-pruner', 'dsh-token-meter', 'dsh-session-projection']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const [{ Context }, { Session, default: Sessions }, { default: Projections }, { default: Meter }, { default: Pruner, PRUNE_MARKER }] =
  await Promise.all(['cordis', 'dsh-session', 'dsh-session-projection', 'dsh-token-meter', 'dsh-compaction-tool-result-pruner'].map(load));

const root = await mkdtemp(join(resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir()), 'dshr-tool-pruner-'));
const workspace = join(root, 'workspace');
const model = 'deepseek-flash';
const provider = 'deepseek-official';
const liveEndpoint = 'https://api.deepseek.com/anthropic';
const liveMarker = 'DSHR-PRUNER-OK';
const session = 'prune-fixture';
const turns = 40;
const toolCount = 6;
const prunedCount = 5;
const policy = { thresholdRatio: mode === 'headless-bench' ? 0.028 : 0.02, headroomTokens: 8192, retainTokens: 0, maxTokens: 8192 };
const stock = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
await mkdir(workspace);

const block = text => ({ type: 'text', text });
const textLength = content => content.reduce((total, value) => total + (value.type === 'text' ? [...value.text].length : 0), 0);
const callId = turn => `fixture-prior-${turn}`;
const toolId = id => /^fixture-prior-\d+$/.test(id);
const raw = [];
const add = (type, data, extra) => raw.push({ type, data, ...extra, seq: raw.length, time: historyTime + raw.length }) - 1;
const historyRoute = { provider, model, maxTokens: 256000, reasoningEffort: 'off' };
for (const event of completedTextHistory(turns)) {
  const { type, data, surfaceOp } = event;
  if (type === 'step/start' && data.turn === 1) {
    add(type, data);
    add('system/message', { ...data, message: { id: 'pruner-head', role: 'system', source: { kind: 'system-prompt' },
      content: [block('Synthetic read and search history for a compaction fixture.')] } }, { surfaceOp: 'append' });
    add('request/header', { reason: 'initial', header: { config: historyRoute, adapterDefaults: { maxTokens: true, reasoningEffort: true } } });
    add('request/context', { provider, model, contextWindow: 1048576, systemPromptUpdate: 'in-history' });
    continue;
  }
  if (type === 'assistant/message' && data.turn <= toolCount) {
    const { turn, step } = data;
    const name = turn % 2 === 0 ? 'grep' : 'read';
    const id = callId(turn);
    const args = JSON.stringify(name === 'read' ? { file_path: 'fixture.txt' } : { pattern: 'fixture' });
    add('assistant/message', { ...data, message: { ...data.message, id: `call-${id}`,
      content: [{ type: 'tool-call', id, name, arguments: args }] } }, { surfaceOp: 'append' });
    const dispatch = add('tool/call', { turn, step, callId: id, name, arguments: args });
    const content = turn <= prunedCount ? [block(`read-${turn}: ` + 'x'.repeat(4087) + '😀 extra'),
      block('本 fixture 中间 ' + '中X😀'.repeat(4000)), block('tail-' + '尾'.repeat(1023) + '😀')] : [block('a'.repeat(8192))];
    add('tool/result', { turn, step, message: { id: `result-${id}`, role: 'tool', toolCallId: id, source: { kind: 'tool', callId: id },
      content, isError: false }, meta: { fixture: turn } }, { surfaceOp: 'append', sourceEventSeqs: [dispatch] });
    add('step/end', { turn, step });
    add('step/start', { turn, step: 2 });
    add(type, { ...data, step: 2 }, { surfaceOp });
    continue;
  }
  add(type, type === 'step/end' && data.turn <= toolCount ? { ...data, step: 2 } : data, surfaceOp && { surfaceOp });
}

const header = { version: 4, id: session, cwd: workspace, createdAt: historyTime, isSeeded: false, delegationDepth: 0 };
const context = new Context();
let pruned, originalPrunes, uncutPressure, cutPressure;
try {
  await context.plugin(Sessions);
  await context.plugin(Projections);
  await context.plugin(Meter);
  await context.plugin(Pruner);
  const original = Session.create(session, raw, header);
  original.append('turn/start', { turn: turns + 1 });
  uncutPressure = context.tokenMeter.measure(original).totalTokens;
  originalPrunes = context.toolResultPruner.pruneSession(original);
  cutPressure = context.tokenMeter.measure(original).totalTokens;
  assert.equal(originalPrunes.pruned.length, prunedCount);
  assert.deepEqual(context.toolResultPruner.pruneSession(original).pruned, []);
  original.append('turn/end', { turn: turns + 1, reason: { kind: 'completed' } });
  pruned = original.snapshotEvents();
} finally { await context.fiber.dispose(); }
const regularThreshold = Math.floor(1048576 * policy.thresholdRatio);
assert.ok(uncutPressure > regularThreshold && cutPressure < regularThreshold, JSON.stringify({ uncutPressure, cutPressure, regularThreshold }));

const uncut = join(root, 'seed-uncut');
const cut = join(root, 'seed-pruned');
for (const [data, events] of [[uncut, raw], [cut, pruned]]) {
  await withDshHistory(install, data, 'zstd', store => writeHistory(store, session, workspace, events));
}
const requests = [];
let fixtureError;
let chain;
let overflow;
let rejectSummary;
const server = createServer(async (request, reply) => {
  try {
    const arrivedAt = performance.now();
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let received = '';
    for await (const fragment of request) received += fragment;
    const body = JSON.parse(received);
    const summaryPrompt = 'You are now acting as a compaction engine';
    const isSummary = body.messages.at(-1).content.at(-1).text?.startsWith(summaryPrompt) ?? false;
    const isFirst = requests.length === 0;
    requests.push({ body, bytes: Buffer.byteLength(received), isSummary, arrivedAt });
    if (overflow && isFirst) {
      reply.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({
        error: { type: 'invalid_request_error', message: 'maximum context length exceeded' },
      }));
      return;
    }
    if (rejectSummary && isSummary) { reply.writeHead(401).end(); return; }
    const recent = body.messages.findIndex(message => message.content.some(part => part.type === 'text' && part.text.includes(prompt)));
    if (chain && !isSummary) assert.ok(recent >= 0, 'ordinary request is missing the tool-chain prompt');
    const input = chain && !isSummary ? { ...body, messages: body.messages.slice(recent) } : body;
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(input,
      chain && !isSummary ? 'directory-chain' : 'text', workspace, false, isSummary ? summaryPrompt : prompt));
  } catch (error) {
    fixtureError = error;
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port, DSHR_BENCH_IPC: '1' });
const nativeEnv = Object.fromEntries(Object.entries(env).filter(([name]) => name.toLowerCase() !== 'path'));
nativeEnv.Path = '';

async function run(label, seed, { official = false, auto = false, useTools = false, settings = policy,
  prune = true, forceOverflow = false, failSummary = false, live = false } = {}) {
  const data = join(root, label);
  await cp(seed, data, { recursive: true });
  const patch = data + '.patch.yml';
  const profile = data + '.profile.json';
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    ...(useTools && mode === 'headless-bench' ? [{ id: 'repeat-tool-reminder', disabled: true }] : []),
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off', ...(live && { maxTokens: 128 }) } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'compaction-basic', config: { ...settings, auto } }, { id: 'tool-result-pruner', disabled: !prune },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home: env.DSH_HOME, patches: [patch] } }));
  const args = official ? [stock, '--profile', 'headless', '--patch', patch, '--session-id', session, prompt]
    : ['run', '--profile', profile, '--workspace', workspace, '--session', session, '--model', model,
      ...(useTools ? ['--allow-tool', 'working_directory'] : []), '--', live ? `Reply only with ${liveMarker}.` : prompt];
  const targetEnv = live ? { ...nativeEnv, DEEPSEEK_BASE_URL: liveEndpoint, DEEPSEEK_API_KEY: process.env.DEEPSEEK_API_KEY }
    : official ? env : nativeEnv;
  if (live) assert.ok(targetEnv.DEEPSEEK_API_KEY, 'set DEEPSEEK_API_KEY in the current environment');
  requests.length = 0;
  fixtureError = undefined;
  chain = useTools;
  overflow = forceOverflow;
  rejectSummary = failSummary;
  const start = performance.now();
  const exe = official ? process.execPath : cli;
  const child = spawn(processTree || exe, processTree ? [exe, ...args] : args, { cwd: workspace, env: targetEnv,
    stdio: ['ignore', 'pipe', 'pipe'], timeout: 55_000 });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', fragment => { stdout += fragment; });
  child.stderr.setEncoding('utf8').on('data', fragment => { stderr += fragment; });
  const [status] = await once(child, 'close');
  const elapsedMs = performance.now() - start;
  assert.ifError(fixtureError);
  assert.equal(status, 0, live ? `${label}: possible HTTP status ${stderr.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown'}` : `${label}\n${stderr}`);
  if (live) {
    assert.ok(stdout.includes(liveMarker), 'provider response omitted the fixture marker');
    assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
    return { data, elapsedMs };
  }
  assert.equal(stdout.trim(), chunks.join(''));
  if (!official) assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
  let peakCommitBytes;
  if (processTree) {
    const stats = stderr.split('\n').find(line => line.startsWith('DSHR_PROCESS_TREE '));
    assert.ok(stats);
    peakCommitBytes = JSON.parse(stats.slice('DSHR_PROCESS_TREE '.length)).peakCommitBytes;
    assert.ok(peakCommitBytes > 0);
  }
  return { data, elapsedMs, firstRequestMs: requests[0].arrivedAt - start, peakCommitBytes, requests: requests.slice() };
}

function history(data) {
  const result = spawnSync(cli, ['history', '--data-dir', data, '--session', session],
    { cwd: workspace, env: nativeEnv, encoding: 'utf8', timeout: 20_000, maxBuffer: 8 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout).events;
}

function assertPrunePairs(events) {
  const pairs = events.flatMap((event, index) => event.type === 'compaction/prune'
    ? [{ charge: event.data, replacement: events[index + 1] }] : []);
  assert.equal(pairs.length, originalPrunes.pruned.length);
  for (const [index, { replacementSeq }] of originalPrunes.pruned.entries()) {
    const { charge, replacement } = pairs[index];
    assert.deepEqual(charge, pruned[replacementSeq - 1].data);
    assert.deepEqual(replacement, { ...pruned[replacementSeq], seq: replacement.seq, time: replacement.time });
  }
}

function historicalResults(body) {
  return body.messages.flatMap(message => message.content).filter(part => part.type === 'tool_result' && toolId(part.tool_use_id));
}
function measurement({ elapsedMs, firstRequestMs, peakCommitBytes, requests: seen, data }, expectPruned, prepruned) {
  const prior = prepruned ? pruned : raw;
  const saved = history(data);
  assert.deepEqual(saved.slice(0, prior.length), prior);
  assert.equal(saved.slice(prior.length).filter(event => event.type === 'tool/result' && event.surfaceOp === 'append').length, 8);
  if (expectPruned) assertPrunePairs(saved);
  assert.equal(seen.length, 9);
  const lengths = expectPruned ? originalPrunes.pruned.map(row => row.charsAfter) : originalPrunes.pruned.map(row => row.charsBefore);
  for (const entry of seen) {
    assert.equal(entry.isSummary, false);
    const results = historicalResults(entry.body);
    assert.equal(results.length, toolCount);
    for (const [index, value] of results.entries()) {
      assert.equal(textLength(value.content), index < prunedCount ? lengths[index] : 8192);
      assert.equal(value.content.some(part => part.text.includes(PRUNE_MARKER)), expectPruned && index < prunedCount);
    }
  }
  return { elapsedMs, firstRequestMs, ...(processTree && { peakCommitBytes }), firstBytes: seen[0].bytes,
    transmittedBytes: seen.reduce((sum, row) => sum + row.bytes, 0) };
}

async function originalReference() {
  const original = await run('headless-auto', uncut, { official: true, auto: true });
  const log = history(original.data);
  assert.deepEqual(log.slice(0, raw.length), raw);
  assertPrunePairs(log);
  assert.deepEqual(original.requests.map(row => row.isSummary), [false]);
  assert.equal(historicalResults(original.requests[0].body).length, toolCount);
  return original;
}

async function nativeProof() {
  const original = await originalReference();
  const rust = await run('rust-auto', uncut, { auto: true });
  const saved = history(rust.data);
  assert.deepEqual(saved.slice(0, raw.length), raw);
  assertPrunePairs(saved);
  assert.deepEqual(rust.requests.map(row => row.isSummary), [false]);
  assert.deepEqual(historicalResults(rust.requests[0].body), historicalResults(original.requests[0].body));

  const resumed = await run('official-resume-rust', rust.data, { official: true, auto: true });
  assertPrunePairs(history(resumed.data));
  assert.deepEqual(history(resumed.data).slice(0, saved.length), saved);
  assert.deepEqual(resumed.requests.map(row => row.isSummary), [false]);
  assert.deepEqual(historicalResults(resumed.requests[0].body), historicalResults(rust.requests[0].body));
  const rustResumed = await run('rust-resume-official', original.data, { auto: true });
  assertPrunePairs(history(rustResumed.data));
  assert.deepEqual(rustResumed.requests.map(row => row.isSummary), [false]);
  assert.deepEqual(historicalResults(rustResumed.requests[0].body), historicalResults(original.requests[0].body));

  const disabled = await run('pruner-disabled', uncut, { auto: true, prune: false });
  assert.deepEqual(disabled.requests.map(row => row.isSummary), [true, false]);
  assert.ok(!history(disabled.data).some(event => event.type === 'compaction/prune'));
  const high = { ...policy, thresholdRatio: 0.8 };
  const below = await run('below-threshold', uncut, { auto: true, settings: high });
  assert.deepEqual(below.requests.map(row => row.isSummary), [false]);
  assert.ok(!history(below.data).some(event => event.type === 'compaction/prune'));
  assert.ok(below.requests[0].body.messages.some(message => message.content.some(part =>
    part.type === 'tool_result' && textLength(part.content) === originalPrunes.pruned[0].charsBefore)));

  const overflowing = await run('overflow-summary-failed', uncut,
    { auto: true, settings: high, forceOverflow: true, failSummary: true });
  assert.deepEqual(overflowing.requests.map(row => row.isSummary), [false, true, false]);
  const overflowEvents = history(overflowing.data);
  assertPrunePairs(overflowEvents);
  assert.match(overflowEvents.find(event => event.type === 'compaction/end').data.error, /401/);
  assert.deepEqual(historicalResults(overflowing.requests[2].body), historicalResults(rust.requests[0].body));

  const switchedSeed = join(root, 'seed-pro');
  const switched = structuredClone(raw);
  switched.find(event => event.type === 'request/header').data.header.config.model = 'deepseek-v4-pro';
  const renamedContext = switched.find(event => event.type === 'request/context').data;
  renamedContext.model = 'deepseek-v4-pro';
  delete renamedContext.systemPromptUpdate;
  await withDshHistory(install, switchedSeed, 'zstd', store => writeHistory(store, session, workspace, switched));
  const switchResult = await run('pruned-before-route', switchedSeed, { auto: true });
  assert.deepEqual(switchResult.requests.map(row => row.isSummary), [false]);
  const switchEvents = history(switchResult.data);
  assertPrunePairs(switchEvents);
  const route = switchEvents.findLast(event => event.type === 'request/header');
  assert.equal(route.data.header.config.model, model);
  assert.equal(route.data.startsSeries, true);
  assert.ok(switchEvents.findLast(event => event.type === 'compaction/prune').seq < route.seq);

  return { originalHeadlessActsBeforeSummary: true, equivalentPrunePairs: true, originalHistoryPreserved: true,
    officialAndRustAdoptEachOthersRecords: true, nativeWithEmptyPath: true, disabledAndLowPressureVerified: true,
    overflowRetriesAfterSummaryFailure: true, pruneFinishesBeforeRouteChange: true };
}

async function benchmark() {
  const warmups = trials === 1 ? 0 : 2;
  const baseline = mode === 'baseline';
  const sides = mode === 'headless-bench' ? ['official', 'pruned'] : ['uncut', 'pruned'];
  const samples = [];
  for (let index = 0; index < trials + warmups; index++) {
    const pair = {};
    for (const key of index % 2 ? [...sides].reverse() : sides) {
      await setTimeout(125);
      const expectPruned = key !== 'uncut';
      const prepruned = baseline && expectPruned;
      const output = await run(`bench-${index}-${key}`, prepruned ? cut : uncut,
        { useTools: true, official: key === 'official', auto: !baseline && expectPruned });
      pair[key] = measurement(output, expectPruned, prepruned);
    }
    if (index >= warmups) samples.push(pair);
  }
  const summaries = Object.fromEntries(Object.keys(samples[0].pruned).map(metric => [metric,
    Object.fromEntries(sides.map(key => {
      const values = samples.map(sample => sample[key][metric]).sort((a, b) => a - b);
      return [key, { p50: values[Math.floor(trials / 2)], p95: values[Math.ceil(trials * 0.95) - 1] }];
    }))]));
  const comparison = baseline ? 'same Rust executable, old history with or without upstream-written tool result replacements'
    : mode === 'headless-bench' ? 'official Headless and Rust CLI each prunes the same old history' : 'same Rust CLI with automatic pruning on or off';
  return { comparison, trials, warmups, summaries, samples };
}

async function liveProof() {
  const live = await run('provider', uncut, { auto: true, live: true });
  const saved = history(live.data);
  assert.deepEqual(saved.slice(0, raw.length), raw);
  assertPrunePairs(saved);
  const added = saved.slice(raw.length);
  assert.ok(!added.some(event => event.type === 'compaction/start'));
  const response = added.find(event => event.type === 'assistant/message');
  assert.ok(response.data.usage?.totalTokens > 0);
  assert.equal(added.at(-1).data.reason.kind, 'completed');
  return { model, endpoint: liveEndpoint, providerUsedPrunedHistory: true, noSummary: true,
    usage: response.data.usage, workerCount: 0, elapsedMs: live.elapsedMs };
}

try {
  if (mode === 'baseline') await originalReference();
  const results = mode === 'native' ? await nativeProof() : mode === 'live' ? await liveProof() : await benchmark();
  const evidence = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), node: process.version, turns, toolCount, prunedCount,
    policy, regularThreshold, uncutPressure, cutPressure, originalPrunes,
    ...results };
  await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify({ regularThreshold, uncutPressure, cutPressure, summaries: results.summaries, usage: results.usage }));
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
