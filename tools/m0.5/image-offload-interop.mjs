import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installation, executable, report, sampleCount = '0'] = process.argv.slice(2);
assert.ok(installation && executable && report);
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const install = resolve(installation), cli = resolve(executable);
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
assert.equal(require('@deepseek-ai/dsh-compaction-image-offload/package.json').version, version);
const load = name => import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
const root = await mkdtemp(join(tmpdir(), 'dshr-image-offload-'));
const workspace = join(root, 'workspace'), home = join(root, 'home'), seed = join(root, 'seed');
await mkdir(workspace);
const id = 'offload-fixture';
const names = ['older-中文.png', 'same-object.png', 'recent.png'];
const width = 640, height = 480;
const pixels = Buffer.alloc(width * height * 3);
let random = 17;
for (let i = 0; i < pixels.length; i++) {
  random = (Math.imul(random, 1664525) + 1013904223) >>> 0;
  pixels[i] = random >>> 24;
}
const png = await require('sharp')(pixels, { raw: { width, height, channels: 3 } }).png().toBuffer();
const { Context } = await load('cordis');
const attachments = new Context();
await attachments.plugin((await load('dsh-attachment-local')).default, { dshHome: home });
let refs;
try {
  refs = [];
  for (const name of names) refs.push(await attachments.attachments.saveImage({ name, mediaType: 'image/png', data: png }));
} finally {
  await attachments.fiber.dispose();
}
assert.equal(new Set(refs.map(ref => ref.attachmentId)).size, 1);
assert.equal(refs[0].bytes, png.length);
const earlier = completedTextHistory(3);
earlier.splice(2, 0, { type: 'system/message', surfaceOp: 'append', data: { turn: 1, step: 1,
  message: { id: 'offload-system', role: 'system', source: { kind: 'system-prompt' },
    content: [{ type: 'text', text: 'Image offload fixture system prompt.' }] } } },
{ type: 'request/header', data: { reason: 'initial', header: {
  config: { provider: 'deepseek-official', model: 'deepseek-flash', maxTokens: 256000, reasoningEffort: 'off' },
  adapterDefaults: { maxTokens: true, reasoningEffort: true },
} } },
{ type: 'request/context', data: { provider: 'deepseek-official', model: 'deepseek-flash', contextWindow: 1048576,
  systemPromptUpdate: 'in-history' } });
const user = earlier.filter(event => event.type === 'user/message');
for (const [index, ref] of refs.entries()) user[Number(index === 2)].data.content.push({ type: 'image', attachment: ref });
earlier.forEach((event, seq) => Object.assign(event, { seq, time: historyTime + seq }));
await withDshHistory(install, seed, 'zstd', store => writeHistory(store, id, workspace, earlier));

const logs = data => withDshHistory(install, data, 'zstd', async store => {
  const handle = await store.open(id, 'read');
  try { return (await handle.read()).events; } finally { await handle.close(); }
});
const targets = [{ seq: user[0].seq, imageIndexes: [0, 1] }];
const encoded = Math.ceil(png.length / 3) * 4;
const caps = {
  count: { maxImagesPerRequest: 2, imageOffloadCountQuantum: 2 },
  inline: { maxInlineRequestImageBytes: 2 * encoded, inlineImageOffloadByteQuantum: encoded },
  raw: { maxRequestFilesBytes: 2 * png.length, imageOffloadByteQuantum: png.length },
  generous: {},
};
const summarize = 'You are now acting as a compaction engine';
const omittedNames = blocks => blocks.filter(block => block.text?.startsWith('[image omitted to fit request image limits;'))
  .map(block => names.find(name => block.text.includes(JSON.stringify(name))));
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
let active;
const server = createServer(async (request, reply) => {
  const current = active;
  try {
    assert.equal(request.headers['x-api-key'], fixtureKey);
    assert.equal(request.method, 'POST');
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    if (request.url === '/v1/files') {
      current.uploads++;
      reply.writeHead(400, { 'Content-Type': 'application/json' }).end('{"error":{"type":"invalid_request_error","message":"Fixture uses inline images."}}');
      return;
    }
    assert.equal(request.url, '/v1/messages');
    const raw = Buffer.concat(chunks), body = JSON.parse(raw);
    const blocks = body.messages.flatMap(message => message.content);
    const placeholders = omittedNames(blocks);
    const images = blocks.filter(block => block.type === 'image');
    assert.deepEqual(placeholders, current.expectedOmissions);
    assert.equal(images.length, current.expectedImages);
    for (const image of images) {
      assert.equal(image.source.type, 'base64');
      assert.equal(digest(Buffer.from(image.source.data, 'base64')), digest(png));
    }
    if (current.live) {
      const events = await logs(current.data);
      assert.deepEqual(events.filter(event => event.type === 'image/offload').map(event => event.data.targets), [targets]);
    }
    const isSummary = blocks.some(block => block.text?.includes(summarize));
    current.messages.push({ bytes: raw.length, placeholders, imageCount: images.length, isSummary });
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(
      messagesAnswer(body, 'text', workspace, false, isSummary ? summarize : prompt));
  } catch (error) {
    current.errors.push(error.message.split('\n')[0]);
    reply.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const platform = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(key.toLowerCase())));

async function run(label, { official = false, limit = 'count', disabled = false, live = false,
  manual = false, useData, files = false, expectedOmissions = disabled || limit === 'generous' ? [] : names.slice(0, 2),
  expectedImages = disabled ? 0 : limit === 'generous' ? 3 : 1 } = {}) {
  const data = useData ?? join(root, label + '-sessions');
  if (!useData) await cp(seed, data, { recursive: true });
  const patch = join(root, label + '.yml');
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'image-offload', disabled },
    { id: 'compaction-basic', config: { auto: false } },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off', ...caps[limit] } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  ]));
  const profile = join(root, label + '.json');
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const env = { ...platform, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
    DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port, DSHR_BENCH_IPC: '1' };
  if (!official) for (const key of Object.keys(env)) if (key.toLowerCase() === 'path') env[key] = '';
  const args = official ? [join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'), '--profile', 'headless', '--patch', patch,
    '--session-id', id, '--json', '--', prompt] : [manual ? 'compact' : 'headless', '--profile', profile,
    ...(manual ? ['--session', id] : ['--session-id', id]), '--workspace', workspace,
    ...(manual ? ['--json'] : ['--model', 'deepseek-flash', '--reasoning-effort', 'off', '--image-projection', 'rust',
      ...(files ? ['--image-transport', 'files'] : []), '--json', '--', prompt])];
  const current = { data, expectedOmissions, expectedImages, live, messages: [], errors: [], uploads: 0 };
  active = current;
  const start = performance.now();
  const command = official ? process.execPath : cli;
  const child = spawn(meter ?? command, meter ? [command, ...args] : args, { cwd: workspace, env, timeout: 45000 });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', text => { stdout += text; });
  child.stderr.setEncoding('utf8').on('data', text => { stderr += text; });
  const [status] = await once(child, 'close');
  const ms = performance.now() - start;
  assert.deepEqual(current.errors, [], label);
  assert.equal(status, disabled ? 1 : 0, label + '\n' + stderr + '\n' + stdout.slice(-2000));
  if (!official) assert.ok(!stderr.includes('DSHR_NODE_IPC '), label);
  assert.equal(current.messages.length, disabled ? 0 : 1, label);
  if (manual) assert.ok(current.messages[0].isSummary);
  const events = await logs(data);
  assert.deepEqual(events.slice(0, earlier.length), earlier);
  assert.ok(!events.slice(earlier.length).some(event => event.type === 'request/retry'));
  const decisions = events.filter(event => event.type === 'image/offload').map(event => event.data.targets);
  assert.deepEqual(decisions, expectedOmissions.length ? [targets] : [], label);
  if (disabled) assert.equal(events.at(-1).data.reason.error.code, 'IMAGE_OFFLOAD_REQUIRED');
  const peak = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (meter) assert.ok(peak, label);
  const peakCommitBytes = peak ? JSON.parse(peak.slice('DSHR_PROCESS_TREE '.length)).peakCommitBytes : undefined;
  return { data, ms, decisions, messages: current.messages, uploads: current.uploads, peakCommitBytes };
}

try {
  const native = await run('native', { live: true });
  const original = await run('original', { official: true, live: true });
  const stockContinues = await run('original-continues', { official: true, useData: native.data, limit: 'generous',
    expectedOmissions: names.slice(0, 2), expectedImages: 1 });
  const rustContinues = await run('rust-continues', { useData: original.data, limit: 'generous',
    expectedOmissions: names.slice(0, 2), expectedImages: 1 });
  const inline = await run('inline-budget', { limit: 'inline', files: true, live: true });
  assert.ok(inline.uploads >= 1);
  const stockInline = await run('stock-inline-budget', { official: true, limit: 'inline', live: true });
  const raw = await run('raw-budget', { limit: 'raw' });
  const stockRaw = await run('stock-raw-budget', { official: true, limit: 'raw' });
  const disabled = await run('disabled', { disabled: true });
  const manual = await run('manual', { manual: true });
  const generous = await run('generous', { limit: 'generous' });
  const samples = [];
  const modes = ['original', 'rust', 'generous'];
  for (let i = -2; trials && i < trials; i++) {
    const row = {};
    const offset = (i + 2) % modes.length;
    const order = [...modes.slice(offset), ...modes.slice(0, offset)];
    if (i % 2 !== 0) order.reverse();
    for (const name of order) {
      await setTimeout(125);
      const result = await run('bench-' + i + '-' + name, { official: name === 'original',
        limit: name === 'generous' ? 'generous' : 'count' });
      row[name] = { ms: result.ms, bytes: result.messages[0].bytes, peakCommitBytes: result.peakCommitBytes };
    }
    if (i >= 0) samples.push(row);
  }
  const summary = samples.length ? Object.fromEntries(modes.map(name => {
    const times = samples.map(row => row[name].ms).toSorted((a,b) => a-b);
    const memory = meter ? samples.map(row => row[name].peakCommitBytes).toSorted((a,b) => a-b) : undefined;
    return [name, { p50Ms: times[Math.ceil(trials * 0.50) - 1], p95Ms: times[Math.ceil(trials * 0.95) - 1],
      requestBytes: samples[0][name].bytes, peakCommitBytesP50: memory?.[Math.ceil(trials * 0.50) - 1] }];
  })) : undefined;
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: digest(await readFile(cli)), attachmentBytes: png.length, duplicatedAttachment: true,
    cases: { native, original, stockContinues, rustContinues, inline, stockInline, raw, stockRaw, disabled, manual, generous },
    ...(summary && { performance: { trials, summary, samples } }) }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
