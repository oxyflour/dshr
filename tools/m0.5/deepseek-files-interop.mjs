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
import { fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, count = '0'] = process.argv.slice(2);
assert.ok(installArg && cliArg && report, 'Pass the locked installation, candidate executable and evidence path.');
const install = resolve(installArg);
const cli = resolve(cliArg);
const require = createRequire(join(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const scratch = await mkdtemp(join(tmpdir(), 'dshr-files-interop-'));
const workspace = join(scratch, 'workspace');
await mkdir(workspace);
const imageName = 'fixture.png';
const imagePath = join(workspace, imageName);
const width = 640, height = 480;
let state = 17;
const pixels = Buffer.alloc(width * height * 3);
for (let i = 0; i < pixels.length; i++) {
  state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
  pixels[i] = state >>> 24;
}
const png = await require('sharp')(pixels, { raw: {width, height, channels: 3} }).png().toBuffer();
assert.ok(png.length > 768 * 1024 && png.length < 2 * 1024 * 1024);
await writeFile(imagePath, png);

const namespaces = new Map();
let nextId = 0;
let active;
const filesBeta = 'files-api-2025-04-14';
const toolsBeta = 'mid-conversation-tool-changes-2026-07-01';
const call = { name: 'read_image', id: 'files_fixture_image', args: {file_path: imageName}, property: 'file_path' };
const beta = req => (req.headers['anthropic-beta'] ?? '').split(',');
const respond = (res, status, data) => res.writeHead(status, {'Content-Type': 'application/json'}).end(JSON.stringify(data));
const recordedImages = input => input.messages.flatMap(message => message.content).flatMap(block =>
  block.type === 'tool_result' ? block.content : [block]).filter(block => block.type === 'image');

const model = createServer(async (req, res) => {
  const current = active;
  try {
    const key = req.headers['x-api-key'];
    assert.equal(key, current.key);
    const route = /^(\/[a-z]+)\/v1\/(files|messages)(?:\/([^/]+))?$/.exec(req.url);
    assert.ok(route, req.url);
    const [, root, operation, id] = route;
    assert.equal(root, current.endpoint);
    const namespace = root + '\0' + key;
    if (!namespaces.has(namespace)) namespaces.set(namespace, new Set());
    const known = namespaces.get(namespace);
    if (req.method === 'DELETE') {
      assert.equal(operation, 'files');
      assert.ok(beta(req).includes(filesBeta));
      assert.equal(known.delete(id), true);
      current.deletes.push(id);
      respond(res, 200, {type: 'file_deleted', id});
      return;
    }
    assert.equal(req.method, 'POST');
    const chunks = [];
    for await (const bytes of req) chunks.push(bytes);
    const raw = Buffer.concat(chunks);
    if (operation === 'files') {
      assert.ok(beta(req).includes(filesBeta));
      const request = new Request('http://127.0.0.1/v1/files', { method: 'POST', headers: req.headers, body: raw });
      const form = await request.formData();
      assert.equal(form.get('expires_after[anchor]'), 'created_at');
      assert.equal(form.get('expires_after[seconds]'), '604800');
      const part = form.get('file');
      assert.ok(part instanceof File);
      assert.equal(part.type, 'image/png');
      assert.match(part.name, /^dsh-[a-f0-9]{16}-[a-f0-9]{8}\.png$/);
      assert.deepEqual(Buffer.from(await part.arrayBuffer()), png);
      if (current.delayUpload) {
        current.uploads.push(null);
        await setTimeout(current.delayUpload);
        if (!res.destroyed) respond(res, 503, { error: { type: 'overloaded_error' } });
        return;
      }
      if (current.rejectUpload) {
        current.uploads.push(null);
        respond(res, 400, { error: { type: 'invalid_request_error', message: 'Uploads unavailable in fixture.' } });
        return;
      }
      const assigned = 'file_dshr_fixture_' + ++nextId;
      current.uploads.push(assigned);
      known.add(assigned);
      if (current.uploadBarrier) {
        if (current.uploads.length === 2) current.releaseUploads();
        await current.uploadBarrier;
      }
      respond(res, 201, { id: assigned, type: 'file', filename: part.name, mime_type: part.type,
        size_bytes: part.size, created_at: new Date().toISOString() });
      return;
    }
    const input = JSON.parse(raw);
    const images = recordedImages(input);
    const toolChanges = input.messages.flatMap(message => message.content)
      .some(block => block.type === 'tool_addition' || block.type === 'tool_removal');
    const sourceIds = [];
    for (const { source } of images) {
      if (source.type === 'file') sourceIds.push(source.file_id);
      else {
        assert.equal(source.type, 'base64');
        assert.equal(source.media_type, 'image/png');
        assert.deepEqual(Buffer.from(source.data, 'base64'), png);
      }
    }
    assert.equal(beta(req).includes(filesBeta), sourceIds.length > 0);
    assert.equal(beta(req).includes(toolsBeta), toolChanges);
    current.messages.push({ requestBytes: raw.length, imageTypes: images.map(({source}) => source.type), sourceIds, toolChanges });
    const stale = sourceIds.find(fileId => current.rejectAllIds || !known.has(fileId));
    if (stale) {
      current.rejected.push(stale);
      respond(res, 400, {error: { type: 'invalid_request_error', message: 'File ID ' + stale + ' is expired' } });
      return;
    }
    const response = messagesAnswer(input, current.tool && current.messages.length === 1 ? [call] : 'text', workspace);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    current.errors.push(error.message.split('\n')[0]);
    respond(res, 400, { error: {type: 'invalid_request_error', message: 'Fixture rejected the request.'} });
  }
});
model.listen(0, '127.0.0.1');
await once(model, 'listening');

const platform = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(key.toLowerCase())));

const newRequestLog = (key, endpoint, options = {}) => ({
  key, endpoint, ...options, uploads: [], deletes: [], messages: [], rejected: [], errors: [],
});

async function run(label, options = {}) {
  const { official = false, transport = 'files', key = fixtureKey, endpoint = '/anthropic', trailingVersion = false,
    data = join(scratch, label + '-sessions'), home = join(scratch, label + '-home'), id,
    attach = !id && !official, tool = false, rejectUpload = false, rejectAllIds = false,
    delayUpload = 0, extra = [], shared } = options;
  const current = shared ?? newRequestLog(key, endpoint, { tool, rejectUpload, rejectAllIds, delayUpload });
  active = current;
  const url = 'http://127.0.0.1:' + model.address().port + endpoint + (trailingVersion ? '/v1/' : '');
  const env = { ...platform, DSH_HOME: home, DSH_AGENTS_HOME: join(scratch, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
    DEEPSEEK_BASE_URL: url, DEEPSEEK_API_KEY: key, DSHR_BENCH_IPC: '1' };
  let command = cli, args;
  if (official) {
    const patch = join(scratch, label + '.patch.yml');
    await writeFile(patch, JSON.stringify([
      {id: 'session-title-llm', disabled: true}, {id: 'agent-instructions', disabled: true},
      {id: 'llm-deepseek', config: {reasoningEffort: 'off'}},
      {id: 'session-persistence-jsonl', config: {root: data, compression: 'zstd'}},
    ]));
    command = process.execPath;
    args = [join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'), '--profile', 'headless', '--patch', patch];
  } else {
    if (!extra.length) for (const name of Object.keys(env)) if (name.toLowerCase() === 'path') env[name] = '';
    args = ['headless', '--workspace', workspace, '--data-dir', data, '--model', 'deepseek-flash',
      '--reasoning-effort', 'off', '--image-transport', transport,
      ...(attach ? ['--attach-image', imagePath] : []), ...(tool ? ['--allow-tool', 'read_image'] : []), ...extra];
  }
  const start = performance.now();
  const child = spawn(command, [...args, ...(id ? ['--session-id', id] : []), '--json', '--', prompt],
    {cwd: workspace, env, timeout: 65000, stdio: ['ignore', 'pipe', 'pipe']});
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [status] = await once(child, 'close');
  const totalMs = performance.now() - start;
  const errors = [label, ...current.errors, stderr].join('\n');
  if (rejectAllIds) assert.equal(status, 1, errors);
  else assert.equal(status, 0, errors);
  assert.deepEqual(current.errors, [], label);
  const output = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(output.at(-1).reason.kind, rejectAllIds ? 'error' : 'completed', label);
  const session = output[0].sessionId;
  assert.ok(session && (!id || session === id));
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  assert.equal(workers, extra.includes('dsh') ? 1 : 0);
  return { id: session, data, home, uploads: current.uploads, deletes: current.deletes,
    messages: current.messages, rejected: current.rejected, workers, totalMs };
}

function expect(sample, uploads, sources, rejected = []) {
  assert.deepEqual(sample.uploads, uploads);
  assert.deepEqual(sample.messages.flatMap(message => message.sourceIds), sources);
  assert.deepEqual(sample.rejected, rejected);
}

async function history(sample) {
  return withDshHistory(install, sample.data, 'zstd', async store => {
    const handle = await store.open(sample.id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
}

async function index(sample) {
  return JSON.parse(await readFile(join(sample.home, 'llm-deepseek', 'files-v3.json'), 'utf8'));
}

async function measure(starter, fileId) {
  const samples = [];
  const warmups = trials > 1 ? 2 : 0;
  for (let i = -warmups; i < trials; i++) {
    const row = {};
    const order = i % 2 === 0 ? ['official', 'inline', 'files'] : ['files', 'inline', 'official'];
    for (const backend of order) {
      const data = join(scratch, 'bench-' + backend + '-' + i);
      await cp(starter.data, data, {recursive: true});
      await setTimeout(125);
      const sample = await run('bench-' + backend + '-' + i,
        {official: backend === 'official', transport: backend === 'inline' ? 'inline' : 'files',
          data, home: starter.home, id: starter.id, trailingVersion: true});
      expect(sample, [], backend === 'inline' ? [] : [fileId]);
      assert.deepEqual(sample.messages[0].imageTypes, [backend === 'inline' ? 'base64' : 'file']);
      row[backend] = { totalMs: sample.totalMs, requestBytes: sample.messages[0].requestBytes };
    }
    if (i >= 0) samples.push(row);
  }
  const quantiles = values => {
    const sorted = values.toSorted((a, b) => a - b);
    return {p50: sorted[Math.ceil(sorted.length * 0.5) - 1], p95: sorted[Math.ceil(sorted.length * 0.95) - 1]};
  };
  const summary = Object.fromEntries(['official', 'inline', 'files'].map(side => [side, Object.fromEntries(
    ['totalMs', 'requestBytes'].map(metric => [metric, quantiles(samples.map(row => row[side][metric]))]),
  )]));
  return {warmups, trials, samples, summary};
}

try {
  const textOnly = await run('text-only', {attach: false});
  expect(textOnly, [], []);
  const first = await run('rust-first');
  const firstId = first.uploads[0];
  expect(first, [firstId], [firstId]);
  const saved = await history(first);
  const reuse = await run('rust-reuse', {data: first.data, home: first.home, id: first.id, trailingVersion: true});
  expect(reuse, [], [firstId]);
  const combination = await run('tools-beta', {data: first.data, home: first.home, id: first.id,
    extra: ['--allow-tool', 'read_image']});
  expect(combination, [], [firstId]);
  assert.equal(combination.messages[0].toolChanges, true);
  const stock = await run('stock-adopts', {official: true, data: first.data, home: first.home, id: first.id});
  expect(stock, [], [firstId]);
  assert.deepEqual((await history(stock)).slice(0, saved.length), saved);
  const stockFirst = await run('stock-init', {official: true, tool: true});
  const stockId = stockFirst.uploads[0];
  expect(stockFirst, [stockId], [stockId]);
  const stockLog = await history(stockFirst);
  const adoption = await run('rust-adopts', {data: stockFirst.data, home: stockFirst.home, id: stockFirst.id});
  expect(adoption, [], [stockId]);
  assert.deepEqual((await history(adoption)).slice(0, stockLog.length), stockLog);
  const nativeTool = await run('rust-tool', {tool: true, attach: false});
  const toolId = nativeTool.uploads[0];
  expect(nativeTool, [toolId], [toolId]);
  const toolLog = await history(nativeTool);
  assert.ok(toolLog.some(event => event.type === 'tool/result'
    && event.data.message.content.some(block => block.type === 'image')));
  const nativeNode = await run('node-projection', {extra: ['--dsh-install', install, '--image-projection', 'dsh']});
  expect(nativeNode, [nativeNode.uploads[0]], [nativeNode.uploads[0]]);
  const failed = await run('fallback', {rejectUpload: true});
  expect(failed, [null], []);
  assert.deepEqual(failed.messages[0].imageTypes, ['base64']);
  const timeoutPatch = join(scratch, 'timeout.patch.yml');
  await writeFile(timeoutPatch, JSON.stringify([
    {id: 'session-title-llm', disabled: true}, {id: 'agent-instructions', disabled: true},
    {id: 'llm-deepseek', config: {reasoningEffort: 'off', filesApiTimeoutMs: 150}},
  ]));
  const timeoutProfile = join(scratch, 'timeout.json');
  await writeFile(timeoutProfile, JSON.stringify({dshInstall: install, dshProfile: {
    name: 'headless', patches: [timeoutPatch],
  }}));
  const timedOut = await run('upload-deadline', {delayUpload: 1800, extra: ['--profile', timeoutProfile]});
  expect(timedOut, [null], []);
  assert.deepEqual(timedOut.messages[0].imageTypes, ['base64']);
  assert.ok(timedOut.totalMs < 1800, 'Files deadline should allow the inline request while the upload handler is stalled');
  const invalidHome = join(scratch, 'unknown-index-home');
  const invalidIndex = join(invalidHome, 'llm-deepseek', 'files-v3.json');
  await mkdir(join(invalidHome, 'llm-deepseek'), {recursive: true});
  const unrecognized = '{"formatVersion":4,"records":[]}\n';
  await writeFile(invalidIndex, unrecognized);
  const unrecognizedIndex = await run('unknown-index', {home: invalidHome});
  expect(unrecognizedIndex, [], []);
  assert.deepEqual(unrecognizedIndex.messages[0].imageTypes, ['base64']);
  assert.equal(await readFile(invalidIndex, 'utf8'), unrecognized);
  const rejectedTwice = await run('bounded-retry', {rejectAllIds: true});
  assert.equal(rejectedTwice.uploads.length, 2);
  expect(rejectedTwice, rejectedTwice.uploads, rejectedTwice.uploads, rejectedTwice.uploads);
  assert.deepEqual((await index(rejectedTwice)).records, []);
  const shared = newRequestLog(fixtureKey, '/anthropic');
  shared.uploadBarrier = new Promise(resolve => { shared.releaseUploads = resolve; });
  const concurrentHome = join(scratch, 'concurrent-home');
  const [concurrent] = await Promise.all(['writer-one', 'writer-two'].map(label =>
    run(label, {home: concurrentHome, shared})));
  assert.equal(shared.uploads.length, 2);
  assert.equal(shared.messages.length, 2);
  assert.deepEqual(shared.messages[0].sourceIds, shared.messages[1].sourceIds);
  const winnerId = shared.messages[0].sourceIds[0];
  assert.deepEqual(shared.deletes, shared.uploads.filter(id => id !== winnerId));
  assert.deepEqual((await index(concurrent)).records.map(record => record.fileId), [winnerId]);
  const isolatedByKey = await run('separate-key', {home: first.home, key: 'fixture-second-key'});
  const otherKeyId = isolatedByKey.uploads[0];
  expect(isolatedByKey, [otherKeyId], [otherKeyId]);
  const isolatedByUrl = await run('separate-endpoint', {home: first.home, endpoint: '/other'});
  const otherUrlId = isolatedByUrl.uploads[0];
  expect(isolatedByUrl, [otherUrlId], [otherUrlId]);
  namespaces.get('/anthropic\0' + fixtureKey).delete(firstId);
  const refreshed = await run('refresh', {data: first.data, home: first.home, id: first.id});
  const refreshedId = refreshed.uploads[0];
  expect(refreshed, [refreshedId], [firstId, refreshedId], [firstId]);
  assert.notEqual(firstId, refreshedId);
  const readonlyIndex = await index(refreshed);
  assert.equal(readonlyIndex.formatVersion, 3);
  assert.deepEqual(new Set(readonlyIndex.records.map(record => record.fileId)), new Set([refreshedId, otherKeyId, otherUrlId]));
  assert.equal(new Set(readonlyIndex.records.map(record => record.scope)).size, 3);
  assert.equal(new Set(readonlyIndex.records.map(record => record.variantId)).size, 1);
  assert.equal(JSON.stringify(readonlyIndex).includes(fixtureKey), false);
  const expiring = readonlyIndex.records.find(record => record.fileId === refreshedId);
  expiring.expiresAt = Date.now() + 60_000;
  await writeFile(join(refreshed.home, 'llm-deepseek', 'files-v3.json'), JSON.stringify(readonlyIndex));
  const early = await run('refresh-before-expiry', {data: first.data, home: first.home, id: first.id});
  const earlyId = early.uploads[0];
  expect(early, [earlyId], [earlyId]);
  assert.notEqual(earlyId, refreshedId);
  const wire = { inline: failed.messages[0].requestBytes, files: first.messages[0].requestBytes };
  const evidence = {upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    fixture: {width, height, mediaType: 'image/png', bytes: png.length}, wire,
    verified: {nativeUpload: true, explicitV1RootReuse: true, twoWayOriginalCacheInteroperability: true,
      restartReusesFileId: true, toolResultImages: true, nodeProjection: true,
      uploadFailureFallsBackInline: true, staleIdRefreshesOnce: true, keyAndEndpointScoped: true,
      textUsesNoFiles: true, credentialsAbsentFromIndex: true, combinedBetas: true,
      boundedStaleRetries: true, concurrentWinnerAndDuplicateCleanup: true, unknownIndexPreserved: true,
      refreshMarginTriggersUploadBeforeMessages: true, uploadTimeoutFallsBackBeforeStalledResponse: true},
    ...(trials && { benchmark: await measure(early, earlyId) }) };
  await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify({wire, benchmark: evidence.benchmark?.summary}));
} finally {
  model.closeAllConnections();
  model.close();
}
