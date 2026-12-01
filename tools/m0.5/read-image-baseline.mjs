import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, open, readFile, readdir, symlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, report, cliArg, count = '0'] = process.argv.slice(2);
assert.ok(installArg && report, 'Pass the locked installation and evidence output path.');
const install = resolve(installArg);
const cli = cliArg && resolve(cliArg);
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0 && (cli || trials === 0));
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const loopbackGuard = new URL('./loopback-only.mjs', import.meta.url).href;
const require = createRequire(join(install, 'package.json'));
const upstreamVersion = require('@deepseek-ai/dsh/package.json').version;
assert.equal(upstreamVersion, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-tool-fs/package.json').version, upstreamVersion);
const home = await mkdtemp(join(tmpdir(), 'dshr-read-image-'));
const workspace = join(home, 'workspace');
await mkdir(workspace);
const image = 'fixture.png';
const picture = await require('sharp')({create: {width: 512, height: 384, channels: 3, background: '#c84e50'}})
  .png().toBuffer();
await writeFile(join(workspace, image), picture);
const call = { name: 'read_image', id: 'tool_fixture_read_image', args: { file_path: image }, property: 'file_path' };
const uploadedId = 'file_fixture_read_image';
let active;
const model = createServer(async (req, res) => {
  try {
    assert.equal(req.headers['x-api-key'], fixtureKey);
    if (req.url === '/v1/files') {
      active.filesRequests++;
      assert.equal(req.method, 'POST');
      const parts = [];
      for await (const part of req) parts.push(part);
      if (active.disableFiles) {
        res.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({
          error: { type: 'invalid_request_error', message: 'Files disabled in inline parity fixture.' },
        }));
        return;
      }
      const upload = new Request('http://127.0.0.1/v1/files', {
        method: req.method, headers: req.headers, body: Buffer.concat(parts),
      });
      const form = await upload.formData();
      const file = form.get('file');
      assert.ok(file instanceof File);
      assert.equal(form.get('expires_after[anchor]'), 'created_at');
      const bytes = Buffer.from(await file.arrayBuffer());
      assert.equal(file.type, 'image/png');
      assert.deepEqual(bytes, picture);
      active.uploads.push({ mediaType: file.type, bytes: bytes.length });
      res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({
        type: 'file', id: uploadedId, created_at: new Date().toISOString(), mime_type: file.type,
        size_bytes: file.size, filename: file.name,
      }));
      return;
    }
    assert.equal(req.url, '/v1/messages');
    req.setEncoding('utf8');
    let raw = '';
    for await (const part of req) raw += part;
    const input = JSON.parse(raw);
    active.inputs.push(input);
    active.modelTimes.push(performance.now());
    const calls = active.inputs.length === 1 && active.call ? [active.call] : 'text';
    // A provider can attempt a tool call even when the host never advertised it.
    const fixture = active.inputs.length === 1 && active.unadvertised ? {
      ...input, tools: [{name: call.name, input_schema: {properties: {file_path: {type: 'string'}}}}],
    } : input;
    const response = messagesAnswer(fixture, calls, workspace);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    active.failures.push(error.message);
    res.writeHead(400).end();
  }
});
model.listen(0, '127.0.0.1');
await once(model, 'listening');

async function run(label, options = {}) {
  const { backend = 'official', path = image, modelName, id, data = join(home, label),
    attachmentHome = join(home, label + '-home'), disableFiles = false, allowed = true, extra = [], isolated = false } = options;
  active = { call: id ? null : { ...call, args: { file_path: path } }, inputs: [], failures: [], uploads: [], disableFiles,
    unadvertised: !allowed,
    filesRequests: 0, modelTimes: [] };
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
      .includes(key.toLowerCase())));
  const endpoint = 'http://127.0.0.1:' + model.address().port;
  Object.assign(env, { DSH_HOME: attachmentHome, DSH_AGENTS_HOME: join(home, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
    DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: fixtureKey, DSHR_BENCH_IPC: '1',
    DSHR_FIXTURE_MODEL_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(model.address().port) });
  if (isolated) for (const key of Object.keys(env)) if (key.toLowerCase() === 'path') env[key] = '';
  let executable, args;
  if (backend === 'official') {
    const patch = join(home, label + '.patch.yml');
    await writeFile(patch, JSON.stringify([
      { id: 'session-title-llm', disabled: true },
      { id: 'agent-instructions', disabled: true },
      { id: 'llm-deepseek', config: { reasoningEffort: 'off', baseURL: endpoint, apiKeyEnv: 'DSHR_FIXTURE_MODEL_KEY' } },
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    ]));
    executable = process.execPath;
    args = ['--import', loopbackGuard, join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'),
      '--profile', 'headless', '--patch', patch];
  } else {
    executable = cli;
    args = ['headless', '--data-dir', data, '--workspace', workspace, '--model', modelName ?? 'deepseek-flash',
      '--reasoning-effort', 'off', '--permission-mode', 'read-only', ...(allowed ? ['--allow-tool', call.name] : []), ...extra];
  }
  const command = [...args, ...(id ? ['--session-id', id] : []), '--json', '--', prompt];
  const started = performance.now();
  const child = spawn(meter || executable, meter ? [executable, ...command] : command,
    { cwd: workspace, env, timeout: 45000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [exit] = await once(child, 'close');
  const totalMs = performance.now() - started;
  assert.equal(exit, 0, [label, ...active.failures, stderr].join('\n'));
  assert.deepEqual(active.failures, []);
  assert.equal(active.inputs.length, id ? 1 : 2);
  const output = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(output.at(-1).reason.kind, 'completed');
  const diagnostics = stderr.split(/\r?\n/);
  const workers = diagnostics.filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  let processTree;
  if (meter) {
    const prefix = 'DSHR_PROCESS_TREE ';
    const measurements = diagnostics.filter(line => line.startsWith(prefix));
    assert.equal(measurements.length, 1, stderr);
    processTree = JSON.parse(measurements[0].slice(prefix.length));
    assert.ok(processTree.processes > 0 && processTree.peakCommitBytes > 0);
  }
  const history = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(output[0].sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  return { ...active, history, id: output[0].sessionId, data, attachmentHome, workers, totalMs,
    ...(processTree && { processTree }),
    firstModelMs: active.modelTimes[0] - started,
    toolRoundTripMs: id ? undefined : active.modelTimes[1] - active.modelTimes[0] };
}

function success(sample, expectFile) {
  const { inputs, history, uploads } = sample;
  const tool = inputs[0].tools?.find(tool => tool.name === call.name);
  assert.ok(tool?.input_schema?.properties?.file_path);
  const result = wireResult(inputs[1]);
  assert.ok(result && !result.is_error);
  const sha256 = createHash('sha256').update(picture).digest('hex');
  const saved = savedResult(history);
  assert.ok(saved && !saved.data.message.isError);
  const blocks = saved.data.message.content;
  assert.deepEqual(blocks.map(block => block.type), ['text', 'image']);
  assert.equal(blocks[1].attachment.attachmentId, 'sha256:' + sha256);
  const wireTypes = result.content.map(block => block.type);
  assert.deepEqual(wireTypes, ['text', 'text', 'image']);
  assert.equal(result.content[0].text, blocks[0].text);
  if (expectFile) {
    assert.deepEqual(uploads, [{ mediaType: 'image/png', bytes: picture.length }]);
    assert.deepEqual(result.content[2].source, { type: 'file', file_id: uploadedId });
  } else {
    assert.deepEqual(uploads, []);
    assert.deepEqual(result.content[2].source, { type: 'base64', media_type: 'image/png', data: picture.toString('base64') });
  }
  return { tool, sourceImage: { sha256, bytes: picture.length, width: 512, height: 384 },
    durableContent: [{ type: 'text', text: blocks[0].text.replace(workspace, '<workspace>') }, blocks[1]],
    wireTypes, ...(expectFile ? { fileUploadMatchesSource: true, uploads, fileIdUsedInToolResult: true }
      : { inlineImageMatchesSource: true }), modelRequests: inputs.length };
}

function wireResult(input) {
  return input.messages.flatMap(message => message.content)
    .find(block => block.type === 'tool_result' && block.tool_use_id === call.id);
}

function savedResult(history) {
  return history.find(({type, data}) => type === 'tool/result' && data.message.toolCallId === call.id);
}

function compareInline(input, baseline) {
  const actual = wireResult(input);
  const stock = wireResult(baseline);
  const withoutHandle = ({ content, ...result }) => ({ ...result, content: [content[0], content[2]] });
  assert.deepEqual(withoutHandle(actual), withoutHandle(stock));
  // Stock Headless can advertise the read-only local object path. The Rust
  // workspace gate exposes only workspace paths, so its hint omits that path.
  const prefix = stock.content[1].text.split('. Normalized copy (')[0];
  assert.ok(actual.content[1].text.startsWith(prefix));
  assert.doesNotMatch(actual.content[1].text, /Normalized copy \(/);
}

async function benchmark() {
  const samples = [];
  const warmups = trials > 1 ? 2 : 0;
  for (let i = -warmups; i < trials; i++) {
    const results = {};
    const timings = {};
    const options = {
      official: { disableFiles: true },
      native: { backend: 'rust', isolated: true },
      originalImages: { backend: 'rust', extra: ['--dsh-install', install,
        '--image-ingest', 'dsh', '--image-projection', 'dsh'] },
    };
    const order = ['official', 'native', 'originalImages'];
    if (i % 2 === 0) order.reverse();
    for (const backend of order) {
      const runResult = await run(`bench-${backend}-${i}`, options[backend]);
      results[backend] = runResult;
      const { totalMs, firstModelMs, toolRoundTripMs, workers, filesRequests, processTree } = runResult;
      timings[backend] = { totalMs, firstModelMs, toolRoundTripMs, workers, filesRequests,
        ...(processTree && { peakCommitBytes: processTree.peakCommitBytes,
          cpuMs: processTree.userCpuMs + processTree.kernelCpuMs }) };
      await setTimeout(125);
    }
    const reference = success(results.official, false);
    for (const backend of ['native', 'originalImages']) {
      assert.deepEqual(success(results[backend], false), reference);
      compareInline(results[backend].inputs[1], results.official.inputs[1]);
    }
    assert.equal(timings.official.filesRequests, 1);
    assert.equal(timings.native.workers, 0);
    assert.equal(timings.originalImages.workers, 1);
    if (i >= 0) samples.push(timings);
  }
  const quantiles = values => {
    const sorted = values.toSorted((a, b) => a - b);
    return { p50: sorted[Math.ceil(sorted.length * .5) - 1], p95: sorted[Math.ceil(sorted.length * .95) - 1] };
  };
  const metrics = ['totalMs', 'firstModelMs', 'toolRoundTripMs', ...(meter ? ['peakCommitBytes', 'cpuMs'] : [])];
  const summary = Object.fromEntries(Object.keys(samples[0]).map(side => [side, Object.fromEntries(
    metrics.map(metric => [metric, quantiles(samples.map(row => row[side][metric]))]),
  )]));
  return { trials, warmups, fixture: 'Pinned official Files endpoint responds with 400 to exercise inline fallback. The tool schema, durable result and inline payload are compared.',
    equalToolSchemaDurableResultAndInlineImageBytes: true, normalizedObjectPathHintsDiffer: true, summary, samples };
}

try {
  const original = await run('stock');
  const evidence = { upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, ...success(original, true) };
  if (cli) {
    evidence.cliSha256 = createHash('sha256').update(await readFile(cli)).digest('hex');
    const native = await run('native', { backend: 'rust', isolated: true });
    const rust = success(native, false);
    assert.deepEqual(rust.tool, evidence.tool);
    assert.deepEqual(rust.durableContent, evidence.durableContent);
    assert.equal(native.workers, 0);
    assert.equal(native.filesRequests, 0);
    const reopened = await run('stock-reopen', { id: native.id, data: native.data, attachmentHome: native.attachmentHome });
    assert.deepEqual(reopened.history.slice(0, native.history.length), native.history);
    assert.deepEqual(wireResult(reopened.inputs[0]).content[2].source, { type: 'file', file_id: uploadedId });
    const adopted = await run('native-adopts-stock', { backend: 'rust', isolated: true, id: original.id,
      data: original.data, attachmentHome: original.attachmentHome });
    assert.deepEqual(adopted.history.slice(0, original.history.length), original.history);
    assert.equal(wireResult(adopted.inputs[0]).content[2].source.data, picture.toString('base64'));
    const reused = await run('stock-reuses-upload', { id: original.id,
      data: original.data, attachmentHome: original.attachmentHome });
    assert.deepEqual(reused.history.slice(0, adopted.history.length), adopted.history);
    assert.equal(reused.filesRequests, 0);
    assert.deepEqual(wireResult(reused.inputs[0]).content[2].source, { type: 'file', file_id: uploadedId });
    const fallback = await run('original-admission', { backend: 'rust', extra: ['--dsh-install', install, '--image-ingest', 'dsh'] });
    assert.deepEqual(success(fallback, false).durableContent, rust.durableContent);
    assert.equal(fallback.workers, 1);
    const gif = 'fixture.gif';
    await require('sharp')(picture).gif().toFile(join(workspace, gif));
    const stockGif = await run('stock-gif', { path: gif, disableFiles: true });
    const rustGif = await run('auto-ingest-gif', { backend: 'rust', path: gif, extra: ['--dsh-install', install] });
    assert.equal(rustGif.workers, 1);
    assert.deepEqual(savedResult(rustGif.history).data.message.content, savedResult(stockGif.history).data.message.content);
    compareInline(rustGif.inputs[1], stockGif.inputs[1]);
    await writeFile(join(home, 'outside.png'), picture);
    await mkdir(join(home, 'outside-folder'));
    await writeFile(join(home, 'outside-folder', image), picture);
    await symlink(join(home, 'outside-folder'), join(workspace, 'linked'), 'junction');
    await writeFile(join(workspace, 'wrong.jpg'), picture);
    const oversized = await open(join(workspace, 'oversized.png'), 'w');
    try { await oversized.truncate(50 * 1024 * 1024 + 1); } finally { await oversized.close(); }
    const denials = [];
    for (const [label, options, code] of [
      ['outside', { path: '../outside.png' }, 'FS_SANDBOX_DENIED'],
      ['junction', { path: 'linked/fixture.png' }, 'FS_SANDBOX_DENIED'],
      ['not-found', { path: 'missing.png' }, 'FS_NOT_FOUND'],
      ['mismatch', { path: 'wrong.jpg' }, 'IMAGE_TYPE_MISMATCH'],
      ['source-size-cap', { path: 'oversized.png' }, 'FS_TOO_LARGE'],
      ['text-only', { modelName: 'deepseek-v4-pro' }, 'IMAGE_UNSUPPORTED_MODEL'],
      ['unadvertised', { allowed: false }, 'TOOL_NOT_FOUND'],
    ]) {
      const sample = await run(label, { backend: 'rust', isolated: true, ...options });
      assert.equal(savedResult(sample.history).data.error.code, code, label);
      assert.equal(wireResult(sample.inputs[1]).is_error, true);
      assert.equal(sample.workers, 0);
      assert.equal(sample.filesRequests, 0);
      assert.equal(sample.inputs[0].tools?.some(tool => tool.name === call.name) ?? false, options.allowed !== false);
      const entries = await readdir(join(sample.attachmentHome, 'attachments')).catch(error => {
        if (error.code !== 'ENOENT') throw error;
        return [];
      });
      assert.deepEqual(entries, []);
      denials.push({ label, code });
    }
    evidence.native = { ...rust, workers: native.workers, officialAdoptsNative: true,
      nativeAdoptsOfficial: true, originalAdmissionMatches: true, gifOriginalNormalizationMatches: true, denials };
    evidence.officialReusesFileIdAfterRestart = true;
    if (trials > 0) evidence.benchmark = await benchmark();
  }
  await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(cli ? 'read_image passed original/native transport and history checks.'
    : 'Locked DSH read_image persisted text and image, uploaded the original PNG, and sent its file ID to the model.');
} finally {
  model.closeAllConnections();
  model.close();
}
