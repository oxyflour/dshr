import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, mode = 'baseline', count = '21'] = process.argv.slice(2);
assert.ok(installArg && cliArg && report, 'pass the locked DSH installation, Rust CLI, and report path');
assert.ok(['baseline', 'native', 'bench', 'headless-bench'].includes(mode));
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0 && trials % 2 === 1);
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const help = spawnSync(cli, ['--help'], { encoding: 'utf8', timeout: 10000 });
assert.equal(help.status, 0, help.stderr);
const nativeImageProjection = help.stdout.includes('--image-projection');
const require = createRequire(join(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
for (const pkg of ['dsh-compaction-basic', 'dsh-token-meter', 'dsh-session']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}

const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(base, { recursive: true });
const root = await mkdtemp(join(base, 'dshr-compaction-baseline-'));
const workspace = join(root, 'workspace');
const seed = join(root, 'seed');
const session = 'compaction-baseline';
const turns = 1000;
const model = 'deepseek-flash';
const summaryInstruction = 'You are now acting as a compaction engine';
const stock = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const assistantText = chunks.join('');
await mkdir(workspace);
const earlier = completedTextHistory(turns);
earlier.splice(2, 0, { type: 'system/message', surfaceOp: 'append', data: { turn: 1, step: 1,
  message: { role: 'system', id: 'compaction-fixture-head', source: { kind: 'system-prompt' },
    content: [{ type: 'text', text: 'Compaction baseline system head.' }] } } },
{ type: 'request/header', data: { reason: 'initial', header: {
  config: { provider: 'deepseek-official', model, maxTokens: 256000, reasoningEffort: 'off' },
  adapterDefaults: { maxTokens: true, reasoningEffort: true },
} } },
{ type: 'request/context', data: { provider: 'deepseek-official', model, contextWindow: 1048576, systemPromptUpdate: 'in-history' } });
earlier.forEach((event, seq) => Object.assign(event, { seq, time: historyTime + seq }));
await withDshHistory(install, seed, 'zstd', store => writeHistory(store, session, workspace, earlier));

const requests = [];
const errors = [];
let scenario;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.method, 'POST');
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    const finalText = body.messages.at(-1).content.at(-1).text ?? '';
    const isSummary = finalText.startsWith(summaryInstruction);
    const previousRoute = scenario?.startsWith('switch-') || scenario === 'image-switch' ? 'deepseek-v4-pro' : model;
    assert.equal(body.model, isSummary ? previousRoute : scenario === 'image-text' ? 'deepseek-v4-pro' : model);
    requests.push({ body, bytes: Buffer.byteLength(raw), isSummary });
    if ((scenario === 'overflow' || scenario === 'unrecovered-overflow') && !isSummary && requests.length === 1) {
      reply.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({
        error: { type: 'invalid_request_error', message: 'maximum context length exceeded' },
      }));
      return;
    }
    if (isSummary && ['failed-summary', 'unrecovered-overflow', 'switch-failed', 'manual-failed'].includes(scenario)) {
      reply.writeHead(401).end();
      return;
    }
    if (isSummary && ['cancelled-summary', 'switch-cancelled', 'manual-cancelled'].includes(scenario)) {
      reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).flushHeaders();
      return;
    }
    const workload = !isSummary && scenario === 'chain' ? 'directory-chain' : 'text';
    const answer = messagesAnswer(body, workload, workspace, false, isSummary ? summaryInstruction : prompt);
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    errors.push(error.message);
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port,
  DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });
const nativeEnv = Object.fromEntries(Object.entries(env).filter(([name]) => name.toLowerCase() !== 'path'));
nativeEnv.Path = '';
const cancelledCases = ['cancelled-summary', 'switch-cancelled', 'manual-cancelled'];

async function run(exe, args, environment, expectedSummaries = [false], test = 'normal') {
  scenario = test;
  requests.length = 0;
  errors.length = 0;
  const beginning = performance.now();
  const child = spawn(exe, args, { cwd: workspace, env: environment, stdio: ['ignore', 'pipe', 'pipe'], timeout: 55_000 });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [status, signal] = await once(child, 'close');
  const elapsedMs = performance.now() - beginning;
  const expectedStatus = cancelledCases.includes(test) ? 130
    : ['unrecovered-overflow', 'switch-failed', 'switch-invalid', 'manual-failed', 'manual-busy'].includes(test) ? 1 : 0;
  assert.equal(status, expectedStatus, `${root} (${signal})\n${stderr}\n${errors.join('\n')}`);
  assert.deepEqual(errors, []);
  if (!test.startsWith('manual-') || expectedStatus !== 0) {
    assert.equal(stdout.trim(), expectedStatus === 0 ? assistantText : '');
  }
  if (test === 'unrecovered-overflow') assert.match(stderr, /CONTEXT_WINDOW_EXCEEDED/);
  if (['switch-failed', 'switch-invalid'].includes(test)) assert.match(stderr, /previous request route is preserved/);
  if (test.startsWith('image-')) {
    assert.equal(stderr.match(/^DSHR_NODE_IPC /gm)?.length ?? 0, nativeImageProjection ? 0 : 1);
  } else if (exe === cli) assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
  assert.deepEqual(requests.map(row => row.isSummary), expectedSummaries, `${root}\n${stderr}`);
  return { sent: requests.slice(), elapsedMs, stdout: stdout.trim() };
}

const policy = { thresholdRatio: 0.04, headroomTokens: 8192, retainTokens: 3000, maxTokens: 8192 };
async function headless(data, auto, source = seed, test = 'normal') {
  await cp(source, data, { recursive: true });
  const patch = `${data}.patch.yml`;
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'compaction-basic', config: { ...policy, auto } },
  ]));
  const ordinary = Array(test === 'chain' ? 9 : 1).fill(false);
  return run(process.execPath, [stock, '--profile', 'headless', '--patch', patch, '--session-id', session, prompt], env,
    auto ? [true, ...ordinary] : ordinary, test);
}

const sessionArgs = data => ['--data-dir', data, '--session', session];
function history(data) {
  const result = spawnSync(cli, ['history', ...sessionArgs(data)],
    { cwd: workspace, env: nativeEnv, encoding: 'utf8', timeout: 20_000, maxBuffer: 12 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout).events;
}

async function native(label, config, expected, test = 'normal', source = seed, tools = []) {
  const data = join(root, label);
  if (typeof source === 'string') await cp(source, data, { recursive: true });
  else await withDshHistory(install, data, 'zstd', store => writeHistory(store, session, workspace, source));
  const patch = `${data}.patch.yml`;
  const profile = `${data}.profile.json`;
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'compaction-basic', config },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home: join(root, 'home'), patches: [patch] } }));
  const common = ['--profile', profile, '--workspace', workspace, '--session', session,
    ...(cancelledCases.includes(test) ? ['--cancel-after-ms', '3000'] : [])];
  const args = test === 'manual-empty'
    ? ['run', ...common, '--', '/compact']
    : test.startsWith('manual-')
      ? ['compact', ...common, '--json']
      : ['run', ...common, '--model', test === 'image-text' ? 'deepseek-v4-pro' : model,
        ...tools.flatMap(name => ['--allow-tool', name]), '--', prompt];
  const useOriginalImages = test.startsWith('image-') && !nativeImageProjection;
  const runResult = await run(cli, args, useOriginalImages ? env : nativeEnv, expected, test);
  return { data, ...runResult, events: history(data) };
}

function checkpoint(events, turn = turns + 1) {
  const [start, summary, end] = events.filter(event => event.type.startsWith('compaction/'));
  assert.deepEqual([start?.type, summary?.type, end?.type], ['compaction/start', 'compaction/summary', 'compaction/end']);
  assert.equal(start.data.turn, turn);
  assert.equal(summary.data.compactionId, start.data.compactionId);
  assert.equal(end.data.compactionId, start.data.compactionId);
  assert.equal(end.data.error, undefined);
  const replacement = events.find(event => event.data.source?.kind === 'compact-checkpoint');
  assert.ok(replacement);
  assert.deepEqual(replacement.surfaceOp, { op: 'replace', startSeq: summary.data.shadowedRange.start, endSeq: summary.data.shadowedRange.end });
  assert.deepEqual(replacement.sourceEventSeqs, [start.seq, summary.seq, ...summary.data.shadowedSeqs]);
  return { start, summary, end };
}

async function nativeCompaction() {
  const control = await native('native-without-auto', { ...policy, auto: false }, [false]);
  const compacted = await native('native-automatic', { ...policy, thresholdRatio: 0.8,
    modelPolicies: [{ provider: 'deepseek-official', model, ...policy }] }, [true, false]);
  assert.deepEqual(compacted.events.slice(0, earlier.length), earlier);
  const { start, summary } = checkpoint(compacted.events);
  const [summarizing, request] = compacted.sent;
  assert.equal(summarizing.body.max_tokens, policy.maxTokens);
  assert.deepEqual(summarizing.body.system, control.sent[0].body.system);
  assert.deepEqual(summarizing.body.tools, control.sent[0].body.tools);
  assert.deepEqual(summarizing.body.messages.slice(0, -1), control.sent[0].body.messages.slice(0, summarizing.body.messages.length - 1));
  assert.ok(request.bytes < control.sent[0].bytes / 10);
  assert.ok(request.body.messages.some(message => message.content.some(block => block.text === '</compacted-summary>')));
  assert.ok(request.body.messages.some(message => message.content.some(block => block.text === earlier.at(-3).data.message.content[0].text)));

  const high = { ...policy, thresholdRatio: 0.8 };
  const overflow = await native('native-overflow', high, [false, true, false], 'overflow');
  checkpoint(overflow.events);
  assert.ok(overflow.events.some(event => event.type === 'assistant/attempt'));
  assert.ok(overflow.sent[2].bytes < overflow.sent[0].bytes / 10);
  const error = await native('native-summary-failure', policy, [true, false], 'failed-summary');
  assert.deepEqual(error.events.filter(event => event.type.startsWith('compaction/')).map(event => event.type), ['compaction/start', 'compaction/end']);
  assert.match(error.events.find(event => event.type === 'compaction/end').data.error, /401/);
  assert.deepEqual(error.sent[1].body, control.sent[0].body);

  const unrecovered = await native('native-overflow-unrecovered', high, [false, true], 'unrecovered-overflow');
  assert.match(unrecovered.events.at(-1).data.reason.error.code, /CONTEXT_WINDOW_EXCEEDED/);
  assert.ok(!unrecovered.events.some(event => event.type === 'compaction/summary'));
  const cancelled = await native('native-cancelled', policy, [true], 'cancelled-summary');
  assert.deepEqual(cancelled.events.filter(event => event.type.startsWith('compaction/')).map(event => event.type), ['compaction/start', 'compaction/end']);
  assert.equal(cancelled.events.at(-1).data.reason.kind, 'aborted');

  const reopened = await native('native-unmatched-start', { ...policy, auto: false }, [false], 'normal', compacted.events.slice(0, start.seq + 1));
  assert.equal(reopened.events[start.seq + 1].type, 'compaction/end');
  assert.equal(reopened.events[start.seq + 1].data.compactionId, start.data.compactionId);
  assert.equal(reopened.events.find(event => event.type === 'turn/end' && event.data.turn === turns + 1).data.reason.kind, 'interrupted');

  const switched = structuredClone(earlier);
  const savedHeader = switched.find(event => event.type === 'request/header').data.header;
  savedHeader.config.model = 'deepseek-v4-pro';
  const legacyTool = { name: 'previous_route_only', description: 'Fixture declaration saved in old history.',
    parameters: { type: 'object', additionalProperties: false } };
  savedHeader.tools = [legacyTool];
  const oldContext = switched.find(event => event.type === 'request/context').data;
  oldContext.model = 'deepseek-v4-pro';
  delete oldContext.systemPromptUpdate;
  const switchedRun = await native('native-model-switch', policy, [true, false], 'switch-success', switched);
  const switchedHeader = switchedRun.events.findLast(event => event.type === 'request/header');
  assert.equal(switchedHeader.data.startsSeries, true);
  assert.equal(switchedHeader.data.header.config.model, model);
  const switchCheckpoint = checkpoint(switchedRun.events);
  assert.equal(switchCheckpoint.summary.data.model, 'deepseek-v4-pro');
  assert.ok(switchCheckpoint.end.seq < switchedHeader.seq);
  assert.deepEqual(switchedRun.sent[0].body.tools, [{ name: legacyTool.name, description: legacyTool.description,
    input_schema: legacyTool.parameters }]);
  assert.ok(!switchedRun.sent[1].body.tools.some(tool => tool.name === legacyTool.name));

  const belowSwitch = await native('native-switch-below-threshold', high, [false], 'normal', switched);
  assert.equal(belowSwitch.events.findLast(event => event.type === 'request/header').data.header.config.model, model);
  assert.ok(!belowSwitch.events.some(event => event.type === 'compaction/start'));
  for (const [test, config, expected, reason] of [
    ['switch-failed', policy, [true], 'error'],
    ['switch-invalid', { ...policy, headroomTokens: 1000000 }, [], 'error'],
    ['switch-cancelled', policy, [true], 'aborted'],
  ]) {
    const blocked = await native(`native-${test}`, config, expected, test, switched);
    assert.equal(blocked.events.findLast(event => event.type === 'request/header').data.header.config.model, 'deepseek-v4-pro');
    assert.ok(!blocked.events.slice(switched.length).some(event => event.data.source?.kind === 'model-selection'));
    assert.equal(blocked.events.at(-1).data.reason.kind, reason);
    if (reason === 'error') assert.equal(blocked.events.at(-1).data.reason.error.code, 'MODEL_SWITCH_COMPACTION_FAILED');
  }

  const activeSystem = structuredClone(earlier);
  const system = 'Keep this updated system message visible.';
  const insert = activeSystem.findIndex(event => event.type === 'step/start' && event.data.turn === 970) + 1;
  activeSystem.splice(insert, 0, { type: 'system/message', surfaceOp: 'append', data: { turn: 970, step: 1,
    message: { role: 'system', id: 'active-system', source: { kind: 'system-prompt' }, content: [{ type: 'text', text: system }] } } });
  activeSystem.forEach((event, seq) => Object.assign(event, { seq, time: historyTime + seq }));
  const updated = await native('native-active-system', { ...policy, compactionRetries: 0 }, [true, false], 'normal', activeSystem);
  assert.ok(!checkpoint(updated.events).summary.data.shadowedSeqs.includes(insert));
  assert.ok(updated.sent[1].body.messages.some(message => message.role === 'system' && message.content.some(block => block.text === system)));

  const originalData = join(root, 'official-adoption');
  await headless(originalData, false, compacted.data);
  assert.deepEqual(history(originalData).slice(0, compacted.events.length), compacted.events);
  await manualCompaction();
  const imagePressure = await imageCompaction();
  return { model, policy, fixtureTurns: turns, controlBytes: control.sent[0].bytes, summaryBytes: summarizing.bytes,
    firstCompactedBytes: request.bytes, overflowRetryBytes: overflow.sent[2].bytes,
    shadowedMessages: summary.data.shadowedSeqs.length, measuredShadowTokens: summary.data.shadowedTokenCount,
    normalPrefixEqual: true, nativeAutomaticAndOverflow: true, summaryFailurePreservesHistory: true,
    overflowFailurePreservesProviderError: true, cancellationClosesTransaction: true, interruptedTransactionRecoverable: true,
    modelSwitchCompactsBeforeAdmission: true, failedOrCancelledSwitchRetainsOldRoute: true,
    savedSummaryToolDeclarationVerified: true, activeSystemUpdateRetained: true, perModelPolicyVerified: true,
    officialAdoptsRustCheckpoint: true, nativeWithEmptyPath: true, manualCommandWithAutoDisabled: true,
    manualCommandSourceAndOfficialAdoption: true, manualAliasEmptyFailureCancellationAndBusy: true, imagePressure };
}

async function manualCompaction() {
  const configuration = { ...policy, auto: false };
  const manual = await native('manual-command', configuration, [true], 'manual-success');
  assert.deepEqual(manual.events.slice(0, earlier.length), earlier);
  const recorded = manual.events.slice(earlier.length);
  assert.deepEqual(recorded.map(event => event.type), [
    'command/run', 'compaction/start', 'compaction/summary', 'user/message', 'compaction/end', 'command/done',
  ]);
  const { start, summary, end } = checkpoint(recorded, null);
  const command = recorded[0].data;
  assert.equal(command.name, 'compact');
  assert.deepEqual(command.source, { kind: 'user' });
  assert.ok([start, summary, end].every(event => event.data.sourceCommandId === command.commandId));
  assert.equal(recorded[3].data.source.sourceCommandId, command.commandId);
  const result = recorded.at(-1).data;
  assert.deepEqual(JSON.parse(manual.stdout), result);
  assert.equal(result.kind, 'success');
  assert.equal(result.sourceEventSeq, summary.seq);
  assert.equal(result.commandId, command.commandId);
  const adopted = join(root, 'official-manual-adoption');
  const official = await headless(adopted, false, manual.data);
  assert.ok(official.sent[0].body.messages.some(message => message.content.some(block => block.text === '</compacted-summary>')));
  assert.deepEqual(history(adopted).slice(0, manual.events.length), manual.events);

  const short = earlier.slice(0, earlier.findIndex(event => event.type === 'turn/start' && event.data.turn === 2));
  const empty = await native('manual-empty', configuration, [], 'manual-empty', short);
  assert.equal(empty.stdout, 'No compactable history yet.');
  assert.deepEqual(empty.events.slice(short.length).map(event => event.type), ['command/run', 'command/done']);
  for (const test of ['manual-failed', 'manual-cancelled']) {
    const closed = await native(test, configuration, [true], test);
    assert.deepEqual(closed.events.slice(0, earlier.length), earlier);
    const events = closed.events.slice(earlier.length);
    assert.deepEqual(events.map(event => event.type), ['command/run', 'compaction/start', 'compaction/end', 'command/done']);
    assert.equal(events[1].data.turn, null);
    assert.equal(events[2].data.sourceCommandId, events[0].data.commandId);
    assert.equal(events[3].data.kind, 'error');
    assert.equal(events[3].data.commandId, events[0].data.commandId);
  }
  const open = earlier.slice(0, earlier.length - 1);
  assert.equal(earlier.at(-1).type, 'turn/end');
  const busy = await native('manual-busy', configuration, [], 'manual-busy', open);
  assert.deepEqual(busy.events, open);
}

async function imageCompaction() {
  const load = name => import(pathToFileURL(require.resolve(name)));
  const [{ default: sharp }, { Context }, { default: Storage }, adapter, llm] = await Promise.all([
    load('sharp'), load('@deepseek-ai/cordis'), load('@deepseek-ai/dsh-attachment-local'),
    load('@deepseek-ai/dsh-llm-deepseek'), load('@deepseek-ai/dsh-llm'),
  ]);
  const context = new Context();
  let refs;
  try {
    await context.plugin(Storage, { dshHome: env.DSH_HOME });
    const data = await sharp({ create: { width: 1024, height: 1024, channels: 3, background: '#55aa99' } }).png().toBuffer();
    refs = await context.attachments.saveImages(['one.png', 'two.png', 'three.png'].map(name => ({ data, mediaType: 'image/png', name })));
  } finally { await context.fiber.dispose(); }

  const connection = adapter.resolveAdapterOptions({});
  const textModel = 'deepseek-v4-pro';
  const images = refs.map(attachment => ({ type: 'image', attachment }));
  const priced = adapter.deepSeekImageRequestPricing(connection, model).priceImages(images);
  const textOnly = adapter.deepSeekImageRequestPricing(connection, textModel).priceImages(images);
  const offloaded = images.map(block => ({ ...block, offloaded: true }));
  const thresholdRatio = 0.0016;
  const threshold = Math.floor(1048576 * thresholdRatio);
  const sum = values => values.reduce((total, { visualTokens, text }) => total + visualTokens + 4 + Math.ceil(text.length / 4), 0);
  assert.ok(sum(priced) > threshold && sum(textOnly) < threshold / 2);
  const configuration = { ...policy, thresholdRatio, retainTokens: 0, compactionRetries: 0 };
  const seedWith = (route, blocks) => {
    const end = earlier.findIndex(event => event.type === 'turn/start' && event.data.turn === 3);
    const events = structuredClone(earlier.slice(0, end));
    events.find(event => event.type === 'user/message').data.content.push(...blocks);
    events.find(event => event.type === 'request/header').data.header.config.model = route;
    const context = events.find(event => event.type === 'request/context').data;
    context.model = route;
    if (route === textModel) delete context.systemPromptUpdate;
    return events;
  };
  const content = row => row.body.messages.flatMap(message => message.content);
  const automatic = await native('image-auto', configuration, [true, false], 'image-auto', seedWith(model, images));
  checkpoint(automatic.events, 3);
  assert.equal(content(automatic.sent[0]).filter(block => block.type === 'image').length, refs.length);
  assert.equal(content(automatic.sent[1]).filter(block => block.type === 'image').length, 0);
  const adopted = join(root, 'official-image-checkpoint-adoption');
  const official = await headless(adopted, false, automatic.data);
  assert.ok(content(official.sent[0]).some(block => block.text === '</compacted-summary>'));
  assert.deepEqual(history(adopted).slice(0, automatic.events.length), automatic.events);

  const switched = await native('image-switch', configuration, [true, false], 'image-switch', seedWith(textModel, images));
  const { end } = checkpoint(switched.events, 3);
  assert.ok(end.seq < switched.events.findLast(event => event.type === 'request/header').seq);
  assert.ok(content(switched.sent[0]).every(block => block.type !== 'image'));
  for (const { text } of textOnly) assert.ok(content(switched.sent[0]).some(block => block.text === text));

  const text = await native('image-text', configuration, [false], 'image-text', seedWith(textModel, images));
  for (const { text: placeholder } of textOnly) assert.ok(content(text.sent[0]).some(block => block.text === placeholder));
  const omitted = await native('image-offloaded', configuration, [false], 'image-offloaded', seedWith(model, offloaded));
  assert.ok(content(omitted.sent[0]).every(block => block.type !== 'image'));
  for (const ref of refs) assert.ok(content(omitted.sent[0]).some(block => block.text === llm.offloadedImageText(ref)));
  return { threshold, images: refs.length, visualRouteAttachmentTokens: sum(priced), textRouteAttachmentTokens: sum(textOnly),
    autoChecksRoutePrice: true, modelSwitchUsesSavedTextProjection: true, storedOffloadedBlocksUsePlaceholders: true,
    ...(nativeImageProjection && { nativeImagePricingAndProjectionWithEmptyPath: true }),
    officialAdoptsImageCheckpoint: true };
}

async function stockBaseline() {
  const uncompactedData = join(root, 'uncompacted');
  const compactedData = join(root, 'compacted');
  const { sent: control } = await headless(uncompactedData, false);
  const { sent: compacted } = await headless(compactedData, true);
  const [summaryRequest, followingRequest] = compacted;
  assert.deepEqual(summaryRequest.body.messages.slice(0, -1), control[0].body.messages.slice(0, summaryRequest.body.messages.length - 1));
  assert.ok(followingRequest.bytes < control[0].bytes / 10);
  assert.ok(followingRequest.body.messages.some(message => message.content.map(block => block.text ?? '').join('\n')
    .includes(`<compacted-summary>\n${assistantText}\n</compacted-summary>`)));
  assert.ok(followingRequest.body.messages.some(message => message.content.some(block => block.text === earlier.at(-3).data.message.content[0].text)));

  const saved = history(compactedData);
  assert.deepEqual(saved.slice(0, earlier.length), earlier);
  const resumed = saved.slice(earlier.length);
  const [start, summary, end] = resumed.filter(event => event.type.startsWith('compaction/'));
  assert.deepEqual([start.type, summary.type, end.type], ['compaction/start', 'compaction/summary', 'compaction/end']);
  assert.equal(start.data.turn, turns + 1);
  assert.equal(summary.data.compactionId, start.data.compactionId);
  assert.equal(end.data.compactionId, start.data.compactionId);
  assert.equal(end.data.error, undefined);
  const checkpoint = resumed.find(event => event.data.source?.kind === 'compact-checkpoint');
  assert.ok(checkpoint);
  assert.deepEqual(checkpoint.surfaceOp, { op: 'replace', startSeq: summary.data.shadowedRange.start, endSeq: summary.data.shadowedRange.end });
  assert.ok(checkpoint.sourceEventSeqs.includes(summary.seq));
  const { sent: adopted } = await run(cli, ['run', ...sessionArgs(compactedData), '--workspace', workspace, '--model', model,
    '--reasoning-effort', 'off', '--', prompt], nativeEnv);
  assert.deepEqual(adopted[0].body.messages.slice(0, followingRequest.body.messages.length), followingRequest.body.messages);
  assert.deepEqual(history(compactedData).slice(0, saved.length), saved);
  return { model, fixtureTurns: turns, policy, controlBytes: control[0].bytes, summaryBytes: summaryRequest.bytes,
    firstCompactedBytes: followingRequest.bytes, nextRustRequestBytes: adopted[0].bytes,
    shadowedMessages: summary.data.shadowedSeqs.length, measuredShadowTokens: summary.data.shadowedTokenCount,
    summaryUsesOriginalPrefix: true, checkpointTransactionVerified: true, rustAdoptsWithEmptyPath: true };
}

async function benchmark() {
  const official = mode === 'headless-bench';
  const warmups = trials === 1 ? 0 : 2;
  const ordinary = Array(9).fill(false);
  const samples = [];
  function result({ sent, elapsedMs, events }, auto) {
    assert.deepEqual(events.slice(0, earlier.length), earlier);
    const added = events.slice(earlier.length);
    const replies = added.filter(event => event.type === 'tool/result');
    assert.equal(replies.length, 8);
    for (const reply of replies) {
      assert.equal(reply.data.message.content[0].text, workspace);
      assert.equal(reply.data.message.isError, false);
    }
    if (auto) checkpoint(added);
    const regular = sent.filter(row => !row.isSummary);
    return { elapsedMs, firstOrdinaryBytes: regular[0].bytes,
      transmittedBodyBytes: sent.reduce((total, row) => total + row.bytes, 0),
      summaryBytes: sent.find(row => row.isSummary)?.bytes ?? 0 };
  }
  for (let index = 0; index < warmups + trials; index++) {
    const pair = {};
    for (const side of index % 2 ? ['rust', 'control'] : ['control', 'rust']) {
      const label = `bench-${index}-${side}`;
      await setTimeout(125);
      const auto = official || side === 'rust';
      let output;
      if (official && side === 'control') {
        const data = join(root, label);
        output = { ...await headless(data, true, seed, 'chain'), events: history(data) };
      } else {
        output = await native(label, { ...policy, auto }, auto ? [true, ...ordinary] : ordinary,
          'chain', seed, ['working_directory']);
      }
      pair[side] = result(output, auto);
    }
    if (index >= warmups) samples.push(pair);
  }
  const summaries = Object.fromEntries(Object.keys(samples[0].rust).map(key => [key,
    Object.fromEntries(['control', 'rust'].map(side => {
      const values = samples.map(sample => sample[side][key]).sort((a, b) => a - b);
      return [side, { p50: values[Math.floor(trials / 2)], p95: values[Math.ceil(trials * 0.95) - 1] }];
    }))]));
  return { model, fixtureTurns: turns, policy, trials, warmups, totalOrdinaryRequests: ordinary.length,
    toolsPerTask: 8, comparison: official ? 'official Headless with auto compaction' : 'same Rust CLI with auto compaction disabled',
    toolResultsAndStoredPrefixesVerified: true, summaries, samples };
}

try {
  const extra = mode === 'baseline' ? await stockBaseline() : mode === 'native' ? await nativeCompaction() : await benchmark();
  const evidence = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), ...extra };
  const output = JSON.stringify(evidence, null, 2) + '\n';
  await writeFile(resolve(report), output);
  if (mode === 'native' || mode === 'baseline') console.log(output);
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
