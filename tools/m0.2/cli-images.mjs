import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { setTimeout } from 'node:timers/promises';
import { withDshHistory, writeHistory } from '../m0.5/session-history-fixture.mjs';

const [installArg, executable, report, sampleCount = '0'] = process.argv.slice(2);
assert.ok(installArg && executable);
const install = resolve(installArg);
const cli = resolve(executable);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const phasePairs = Number(process.env.DSHR_BENCH_LARGE_IMAGE_PHASES ?? '0');
assert.ok(Number.isSafeInteger(phasePairs) && phasePairs >= 0 && (!phasePairs || !trials));
const nativePairs = Number(process.env.DSHR_BENCH_NATIVE_IMAGE_PAIRS ?? '0');
const ingestPairs = Number(process.env.DSHR_BENCH_NATIVE_INGEST_PAIRS ?? '0');
const help = spawnSync(cli, ['--help'], { encoding: 'utf8', timeout: 10000 });
assert.equal(help.status, 0, help.stderr);
const nativeAvailable = help.stdout.includes('--image-projection');
const ingestAvailable = help.stdout.includes('--image-ingest');
assert.ok(Number.isSafeInteger(nativePairs) && nativePairs >= 0 && (!nativePairs || nativeAvailable && !phasePairs && !trials));
assert.ok(Number.isSafeInteger(ingestPairs) && ingestPairs >= 0 && (!ingestPairs || ingestAvailable && !phasePairs && !nativePairs && !trials));
const job = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const load = name => import(pathToFileURL(require.resolve(name)));
const [{ default: sharp }, { Context }, { default: Storage }, adapter] = await Promise.all([
  load('sharp'), load('@deepseek-ai/cordis'), load('@deepseek-ai/dsh-attachment-local'), load('@deepseek-ai/dsh-llm-deepseek'),
]);
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(base, { recursive: true });
const root = mkdtempSync(join(base, 'dshr-images-'));
const cwd = join(root, 'workspace');
mkdirSync(cwd);
const home = join(root, 'official-home');
const source = join(root, 'data');
const copied = join(root, 'exported');
const image = (name, format, background) => sharp({ create: { width: 64, height: 48, channels: 3, background } })
  .toFormat(format).toFile(join(cwd, name));
await image('红.png', 'png', '#ee1122');
await image('blue.jpg', 'jpeg', '#1537ef');
await image('green.webp', 'webp', '#23bc66');
await image('yellow.gif', 'gif', '#eabe1b');
copyFileSync(join(cwd, '红.png'), join(cwd, 'copy-of-red.png'));
writeFileSync(join(cwd, 'bad.png'), 'invalid image');
const files = ['红.png', 'copy-of-red.png', 'blue.jpg', 'green.webp', 'yellow.gif'];
const key = 'synthetic-image-credential';
const digest = data => createHash('sha256').update(data).digest('hex');
const requests = [];
const requestTimes = [];
const errors = [];
let fileCalls = 0;
let check;
const rows = [
  { type: 'message_start', message: { usage: { input_tokens: 9, output_tokens: 0 } } },
  { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } },
  { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: 'Image fixture passed.' } },
  { type: 'content_block_stop', index: 0 },
  { type: 'message_delta', delta: { stop_reason: 'end_turn' }, usage: { output_tokens: 4 } },
  { type: 'message_stop' },
];
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.headers['x-api-key'], key);
    request.setEncoding('utf8');
    let raw = '';
    for await (const part of request) raw += part;
    if (request.url === '/v1/files') {
      fileCalls++;
      response.writeHead(404, { 'Content-Type': 'application/json' }).end('{"error":{"message":"fixture uses inline images"}}');
      return;
    }
    assert.equal(request.url, '/v1/messages');
    const body = JSON.parse(raw);
    requests.push(body);
    requestTimes.push(performance.now());
    check(body);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(rows.map(row => `event: ${row.type}\ndata: ${JSON.stringify(row)}\n\n`).join(''));
  } catch (error) {
    errors.push(String(error));
    response.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const modelEnv = { ...env, DSH_HOME: home, DEEPSEEK_API_KEY: key, DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}`, DSHR_BENCH_IPC: '1' };
const id = 'media';
const pathArgs = (data, label = id) => ['--data-dir', data, '--session', label];
function offline(args) {
  const child = spawnSync(cli, args, { cwd, env: modelEnv, encoding: 'utf8', timeout: 30000 });
  assert.ifError(child.error);
  assert.equal(child.status, 0, child.stderr);
  return JSON.parse(child.stdout);
}
async function execute(exe, args, verify, expected = 0, overrides = {}) {
  check = verify;
  const before = requests.length;
  const started = performance.now();
  const childEnv = { ...modelEnv, ...overrides };
  if (overrides.Path === '') {
    for (const name of Object.keys(childEnv)) {
      if (name.toLowerCase() === 'path' && name !== 'Path') delete childEnv[name];
    }
  }
  const child = spawn(job || exe, job ? [exe, ...args] : args,
    { cwd, env: childEnv, timeout: 55000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const [status] = await once(child, 'close');
  const elapsedMs = performance.now() - started;
  assert.equal(status, expected, `${stderr}\n${errors.join('\n')}`);
  assert.ok(!stderr.includes(key) && !stdout.includes(key));
  const lines = stderr.split('\n');
  const resource = lines.find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (job) assert.ok(resource);
  const diagnostic = prefix => lines.filter(line => line.startsWith(prefix + ' '))
    .map(line => JSON.parse(line.slice(prefix.length + 1)));
  return { stdout: stdout.trim(), stderr, elapsedMs, requests: requests.length - before,
    firstMs: requestTimes[before] - started,
    workers: lines.filter(line => line.startsWith('DSHR_NODE_IPC ')).length,
    ipc: diagnostic('DSHR_NODE_IPC'),
    phases: diagnostic('DSHR_AGENT_PHASES')[0],
    ...(job && { tree: JSON.parse(resource.slice('DSHR_PROCESS_TREE '.length)) }) };
}
const rust = (data, prompt, flags, verify, expected, overrides) => execute(cli, ['run', ...pathArgs(data),
  '--dsh-install', install, ...flags, '--', prompt], verify, expected, overrides);
const media = body => body.messages.flatMap(message => message.content).filter(block => block.type === 'image');
const mediaBytes = body => media(body).map(block => {
  assert.equal(block.source.type, 'base64');
  return { type: block.source.media_type, sha256: digest(Buffer.from(block.source.data, 'base64')) };
});
const hashes = [];
let refs;
let benchmark;
let pagedImage;
let largeImagePhases;
let nativeImages;
let nativeIngest;
const forceDshIngest = ingestAvailable ? ['--image-ingest', 'dsh'] : [];
const stored = (data, prompt, backend, verify, options = {}) => {
  const { code, overrideHome, flags = [] } = options;
  return execute(cli, ['run', ...pathArgs(data),
    ...(backend === 'rust' ? [] : ['--dsh-install', install]),
    ...(backend === 'auto' ? [] : ['--image-projection', backend]),
    ...flags, '--', prompt], verify, code, {
    ...(backend === 'rust' && { Path: '' }), ...(overrideHome && { DSH_HOME: overrideHome }),
  });
};

function summarize(values, size) {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(size * .5) - 1], p95: sorted[Math.ceil(size * .95) - 1] };
}

async function compareStored(seed, label, expectedHashes, count) {
  const samples = { rust: [], dsh: [] };
  const warmups = count > 1 ? 2 : 0;
  const pauseMs = count > 1 ? 125 : 0;
  const initialLog = offline(['history', ...pathArgs(seed)]);
  const sourcePath = offline(['stat', ...pathArgs(seed)]).location.path;
  const before = digest(readFileSync(sourcePath));
  for (let i = -warmups; i < count; i++) {
    let previous;
    for (const backend of i % 2 ? ['dsh', 'rust'] : ['rust', 'dsh']) {
      const data = join(root, `compare-${label}-${backend}-${i}`);
      cpSync(seed, data, { recursive: true });
      if (pauseMs) await setTimeout(pauseMs);
      const run = await stored(data, 'Describe the same saved images.', backend, body => {
        assert.deepEqual(mediaBytes(body), expectedHashes);
        if (previous) assert.deepEqual(body, previous);
        previous = body;
      });
      assert.equal(run.workers, backend === 'rust' ? 0 : 1);
      assert.equal(run.requests, 1);
      assert.equal(run.stdout, 'Image fixture passed.');
      const log = offline(['history', ...pathArgs(data)]);
      assert.deepEqual(log.events.slice(0, initialLog.events.length), initialLog.events);
      assert.equal(log.events.at(-1).data.reason.kind, 'completed');
      if (i >= 0) samples[backend].push({ totalMs: run.elapsedMs, firstMs: run.firstMs, ipc: run.ipc, tree: run.tree });
    }
  }
  assert.equal(digest(readFileSync(sourcePath)), before);
  return { trials: count, warmups, pauseMs, samples,
    summaries: Object.fromEntries(Object.entries(samples).map(([side, rows]) => [side, {
      totalMs: summarize(rows.map(row => row.totalMs), count),
      firstMs: summarize(rows.map(row => row.firstMs), count),
      ...(job && { peakCommitBytes: summarize(rows.map(row => row.tree.peakCommitBytes), count) }),
    }])) };
}

function objectPath(directory, attachment) {
  const sha = attachment.attachmentId.slice(7);
  return join(directory, 'attachments', 'v1', 'objects', sha.slice(0, 2), sha);
}

function attached(data) {
  return offline(['history', ...pathArgs(data)]).events.find(event => event.type === 'user/message' && event.data.source.kind === 'user')
    .data.content.filter(block => block.type === 'image').map(block => block.attachment);
}

function fresh(data, imageHome, names, backend, verify, code = 0) {
  return execute(cli, ['run', ...pathArgs(data),
    ...(backend === 'dsh' ? ['--dsh-install', install, '--image-ingest', 'dsh'] : []),
    ...(backend === 'rust' ? ['--image-ingest', 'rust'] : []),
    '--image-projection', 'rust', ...names.flatMap(name => ['--attach-image', name]), '--', 'Describe the new images.'
  ], verify, code, { DSH_HOME: imageHome, ...(backend !== 'dsh' && { Path: '' }) });
}

async function compareIngest(label, names, count) {
  const samples = { rust: [], dsh: [] };
  const warmups = count > 1 ? 2 : 0;
  const pauseMs = count > 1 ? 125 : 0;
  for (let i = -warmups; i < count; i++) {
    let previous;
    let previousRefs;
    for (const backend of i % 2 ? ['dsh', 'rust'] : ['rust', 'dsh']) {
      const data = join(root, `ingest-${label}-${backend}-${i}`);
      const imageHome = data + '-home';
      if (pauseMs) await setTimeout(pauseMs);
      const run = await fresh(data, imageHome, names, backend, body => {
        assert.equal(media(body).length, names.length);
        if (previous) assert.deepEqual(body, previous);
        previous = body;
      });
      assert.equal(run.requests, 1);
      assert.equal(run.stdout, 'Image fixture passed.');
      assert.equal(run.workers, Number(backend === 'dsh'));
      const refs = attached(data);
      assert.deepEqual(refs.map(ref => ref.name), names);
      if (previousRefs) assert.deepEqual(refs, previousRefs);
      previousRefs = refs;
      for (const ref of refs) {
        const path = objectPath(imageHome, ref);
        assert.deepEqual(readFileSync(path), readFileSync(join(cwd, ref.name)));
        assert.equal(statSync(path).mode & 0o222, 0);
      }
      if (i >= 0) samples[backend].push({ totalMs: run.elapsedMs, firstMs: run.firstMs, ipc: run.ipc, phases: run.phases, tree: run.tree });
    }
  }
  return { trials: count, warmups, pauseMs, samples,
    summaries: Object.fromEntries(Object.entries(samples).map(([side, rows]) => [side, {
      totalMs: summarize(rows.map(row => row.totalMs), count),
      firstMs: summarize(rows.map(row => row.firstMs), count),
      ...(job && { peakCommitBytes: summarize(rows.map(row => row.tree.peakCommitBytes), count) }),
      ...(rows[0].phases && { phases: Object.fromEntries(['imageWorkerOpen', 'imageSave', 'imageSaveNative', 'imageProjectNative'].map(phase =>
        [phase, summarize(rows.map(row => row.phases[phase].totalMs), count)])) }),
    }])) };
}

function put(path, data) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, data);
}

async function seedImageHistory(label, amend) {
  const events = offline(['history', ...pathArgs(source)]).events;
  const user = events.find(event => event.type === 'user/message' && event.data.source.kind === 'user');
  const image = user.data.content.find(block => block.type === 'image');
  user.data.content = [...user.data.content.filter(block => block.type !== 'image'), image];
  amend?.(image);
  const data = join(root, label);
  await withDshHistory(install, data, 'zstd', store => writeHistory(store, id, cwd, events));
  return data;
}
const context = new Context();
try {
  const first = await rust(source, 'Interpret these images.', files.flatMap(name => ['--attach-image', name]), body => {
    assert.equal(body.model, 'deepseek-flash');
    hashes.push(...mediaBytes(body));
    assert.equal(hashes.length, files.length);
    assert.deepEqual(hashes[0], hashes[1]);
  });
  assert.equal(first.stdout, 'Image fixture passed.');
  assert.equal(first.workers, 1);
  const saved = offline(['history', ...pathArgs(source)]);
  refs = saved.events.find(event => event.type === 'user/message').data.content.filter(block => block.type === 'image')
    .map(block => block.attachment);
  assert.deepEqual(refs.map(ref => ref.name), files);
  assert.equal(new Set(refs.map(ref => ref.attachmentId)).size, 4);
  await context.plugin(Storage, { dshHome: home });
  const target = adapter.resolveAdapterOptions({}).models.find(model => model.id === 'deepseek-flash');
  for (const [index, ref] of refs.entries()) {
    const stored = await context.attachments.readImage(ref);
    assert.equal(ref.attachmentId, 'sha256:' + digest(stored.data));
    const raw = await context.attachments.readImageRequest(ref, adapter.resolveRequestImageTarget(target, ref));
    assert.deepEqual(hashes[index], { type: raw.mediaType, sha256: digest(raw.data) });
  }
  if (nativeAvailable) {
    nativeImages = { identicalFullRequests: true, noNodeOrInstallation: true,
      timings: { formats: await compareStored(source, 'formats', hashes, nativePairs || 1) } };
    const one = await seedImageHistory('one-image');
    const corruptHome = join(root, 'corrupt-home');
    const corrupt = Buffer.from((await context.attachments.readImage(refs[0])).data);
    corrupt[corrupt.length - 1] ^= 1;
    put(objectPath(corruptHome, refs[0]), corrupt);
    const escapedHome = join(root, 'escaped-home');
    const outside = join(root, 'outside-image-objects', refs[0].attachmentId.slice(7));
    put(outside, (await context.attachments.readImage(refs[0])).data);
    const prefix = dirname(objectPath(escapedHome, refs[0]));
    mkdirSync(dirname(prefix), { recursive: true });
    symlinkSync(dirname(outside), prefix, 'junction');
    const wrong = await seedImageHistory('wrong-image-metadata', image => image.attachment.width++);
    const checks = [
      { data: one, overrideHome: join(root, 'absent-image-home'), error: /ATTACHMENT_NOT_FOUND/ },
      { data: one, overrideHome: corruptHome, error: /failed integrity verification/ },
      { data: wrong, error: /metadata does not match/ },
      { data: one, overrideHome: escapedHome, error: /outside its authorized object path/ },
    ];
    for (const { data, overrideHome, error } of checks) {
      const result = await stored(data, 'Image source must fail before HTTP.', 'rust',
        () => assert.fail('unverified image request'), { code: 1, overrideHome });
      assert.equal(result.requests, 0);
      assert.equal(result.workers, 0);
      assert.match(result.stderr, error);
    }
    const offloaded = await seedImageHistory('offloaded-image', image => { image.offloaded = true; });
    for (const [sample, flags, pattern] of [
      [offloaded, [], /^\[image omitted to fit request image limits;/],
      [one, ['--model', 'deepseek-v4-pro'], /^\[image omitted because this model accepts text only;/],
    ]) {
      const run = await stored(sample, 'Continue without the raster.', 'rust', body => {
        const blocks = body.messages.flatMap(message => message.content);
        assert.ok(blocks.some(block => typeof block.text === 'string' && pattern.test(block.text)));
        assert.equal(media(body).length, 0);
      }, { flags, overrideHome: join(root, 'absent-placeholder-home') });
      assert.equal(run.workers, 0);
      assert.equal(run.requests, 1);
    }

    const cacheSeed = await seedImageHistory('cached-image');
    const cacheHome = join(root, 'cache-variant-home');
    put(objectPath(cacheHome, refs[0]), (await context.attachments.readImage(refs[0])).data);
    const { width: targetWidth, height: targetHeight, maxBytes: encodedByteBudget } =
      adapter.resolveRequestImageTarget(target, refs[0]);
    const variant = digest(JSON.stringify({ transformVersion: 'request-image-v6',
      attachmentId: refs[0].attachmentId, targetWidth, targetHeight, encodedByteBudget,
      encoding: { webpQualities: [85, 75, 60], webpEffort: 0, jpegQualities: [85, 75, 60],
        order: ['alpha:webp', 'opaque:jpeg'], colourspace: 'srgb' } }));
    const variantData = (await context.attachments.readImage(refs[2])).data;
    put(join(cacheHome, 'cache', 'attachments', 'request-images', variant.slice(0, 2), variant), variantData);
    const cached = await stored(cacheSeed, 'Use the existing request variant.', 'auto', body => {
      assert.deepEqual(mediaBytes(body), [{ type: refs[2].mediaType, sha256: digest(variantData) }]);
    }, { overrideHome: cacheHome });
    assert.equal(cached.workers, 1);
    const strictCache = await stored(cacheSeed, 'Strict backend cannot use the variant.', 'rust',
      () => assert.fail('strict mode sent a cached variant'), { code: 1, overrideHome: cacheHome });
    assert.match(strictCache.stderr, /requires the original DSH projection backend/);
    assert.equal(strictCache.requests, 0);
    nativeImages.localIntegrityAndPathVerified = true;
    nativeImages.textAndOffloadedPlaceholdersWithoutNode = true;
    nativeImages.existingCacheVariantUsesOriginal = true;

    await sharp({ create: { width: 2000, height: 1200, channels: 3, background: '#007777' } })
      .png().toFile(join(cwd, 'resize.png'));
    const resized = join(root, 'resize');
    const initial = await rust(resized, 'Attach the image requiring resize.', ['--attach-image', 'resize.png'], body => {
      assert.equal(media(body).length, 1);
      assert.ok(body.messages.flatMap(message => message.content).some(block =>
        block.text?.includes('request preview') && !block.text.includes('2000x1200px')));
    });
    assert.equal(initial.workers, 1);
    const resizedBytes = mediaBytes(requests.at(-1));
    const resuming = await stored(resized, 'Continue with the resized image.', 'auto',
      body => assert.deepEqual(mediaBytes(body), resizedBytes));
    assert.equal(resuming.workers, 1);
    const strictResize = await stored(resized, 'Strict backend cannot resize.', 'rust',
      () => assert.fail('strict mode transformed an image'), { code: 1 });
    assert.match(strictResize.stderr, /requires the original DSH projection backend/);
    assert.equal(strictResize.requests, 0);
    nativeImages.resizeUsesOriginal = true;
  }
  if (ingestAvailable) {
    const names = files.slice(0, 4);
    const imageHome = join(root, 'native-admission');
    const data = join(root, 'native-admission-session');
    const first = await fresh(data, imageHome, names, 'auto', body => assert.deepEqual(mediaBytes(body), hashes.slice(0, 4)));
    assert.equal(first.workers, 0);
    assert.deepEqual(attached(data), refs.slice(0, 4));
    const readback = new Context();
    try {
      await readback.plugin(Storage, { dshHome: imageHome });
      for (const ref of attached(data)) {
        assert.deepEqual(Buffer.from((await readback.attachments.readImage(ref)).data), readFileSync(join(cwd, ref.name)));
      }
    } finally { await readback.fiber.dispose(); }
    for (const backend of ['dsh', 'rust']) {
      const reused = join(root, 'reuse-native-admission-' + backend);
      const run = await fresh(reused, imageHome, names, backend, body => assert.deepEqual(mediaBytes(body), hashes.slice(0, 4)));
      assert.equal(run.workers, Number(backend === 'dsh'));
      assert.deepEqual(attached(reused), attached(data));
    }
    const png = readFileSync(join(cwd, names[0]));
    const damagedRaster = Buffer.from(png);
    const idat = damagedRaster.indexOf('IDAT');
    assert.ok(idat > 0);
    damagedRaster[idat + 4] ^= 0xff;
    for (const [name, pixels] of [['truncated.png', png.subarray(0, 40)], ['damaged-raster.png', damagedRaster]]) {
      const rejectedHome = join(root, 'invalid-admission-home-' + name);
      writeFileSync(join(cwd, name), pixels);
      const data = join(root, 'rejected-admission-' + name);
      const failed = await fresh(data, rejectedHome, [names[0], name], 'rust',
        () => assert.fail('invalid batch reached HTTP'), 1);
      assert.equal(failed.requests, 0);
      assert.equal(failed.workers, 0);
      assert.equal(existsSync(rejectedHome), false);
      assert.equal(existsSync(data), false);
    }

    const oriented = 'oriented.jpg';
    await sharp({ create: { width: 64, height: 48, channels: 3, background: '#334499' } })
      .withMetadata({ orientation: 6 }).jpeg().toFile(join(cwd, oriented));
    const headers = [names[0], oriented];
    let mixedRefs;
    let mixedBody;
    for (const mode of ['auto', 'dsh']) {
      const imageHome = join(root, 'oriented-home-' + mode);
      const data = join(root, 'oriented-data-' + mode);
      const run = await rust(data, 'Normalize the orientation metadata.', [...(mode === 'dsh' ? forceDshIngest : []),
        ...headers.flatMap(name => ['--attach-image', name])], body => {
        if (mixedBody) assert.deepEqual(body, mixedBody);
        mixedBody = body;
      }, 0, { DSH_HOME: imageHome });
      assert.equal(run.workers, 1);
      const stored = attached(data);
      assert.equal(stored[1].width, 48);
      assert.equal(stored[1].height, 64);
      assert.notEqual(stored[1].attachmentId, 'sha256:' + digest(readFileSync(join(cwd, oriented))));
      if (mixedRefs) assert.deepEqual(stored, mixedRefs);
      mixedRefs = stored;
    }

    const damagedHome = join(root, 'damaged-admission');
    const bad = Buffer.from(readFileSync(join(cwd, names[0])));
    bad[bad.length - 1] ^= 1;
    const damaged = objectPath(damagedHome, refs[0]);
    put(damaged, bad);
    const damagedResult = await fresh(join(root, 'damaged-admission-session'), damagedHome, [names[0]], 'rust',
      () => assert.fail('corrupt attachment reached HTTP'), 1);
    assert.match(damagedResult.stderr, /ATTACHMENT_CORRUPT/);
    assert.deepEqual(readFileSync(damaged), bad);

    const junctionHome = join(root, 'junction-admission');
    const outside = join(root, 'outside-admission');
    mkdirSync(outside);
    mkdirSync(join(junctionHome, 'attachments'), { recursive: true });
    symlinkSync(outside, join(junctionHome, 'attachments', 'v1'), 'junction');
    const junctionResult = await fresh(join(root, 'junction-admission-session'), junctionHome, [names[0]], 'rust',
      () => assert.fail('junction attachment reached HTTP'), 1);
    assert.match(junctionResult.stderr, /reparse points/);
    assert.equal(existsSync(join(outside, 'objects')), false);

    const raceHome = join(root, 'concurrent-admission');
    const uploads = ['a', 'b'].map(side => join(root, 'concurrent-admission-' + side));
    const common = body => assert.deepEqual(mediaBytes(body), hashes.slice(0, 1));
    const beforeRace = requests.length;
    await Promise.all(uploads.map(data => fresh(data, raceHome, [names[0]], 'rust', common)));
    assert.equal(requests.length - beforeRace, uploads.length);
    assert.deepEqual(attached(uploads[0]), attached(uploads[1]));
    const translucent = { width: 64, height: 48, channels: 4, background: { r: 48, g: 80, b: 123, alpha: 0.4 } };
    await sharp({ create: translucent }).png({ progressive: true }).toFile(join(cwd, 'interlaced-alpha.png'));
    await sharp({ create: translucent }).webp().toFile(join(cwd, 'alpha.webp'));
    await sharp({ create: { width: 64, height: 48, channels: 3, background: '#30507b' } })
      .jpeg({ progressive: true }).toFile(join(cwd, 'progressive.jpg'));
    await compareIngest('progressive-alpha', ['interlaced-alpha.png', 'alpha.webp', 'progressive.jpg'], 1);
    nativeIngest = { nativeDefaultWithEmptyPath: true, originalStoreReadsNativeObject: true, invalidBatchPublishesNothing: true,
      corruptionWithCompleteHeaderRejected: true, orientedBatchUsesSameOriginalAdmission: true,
      corruptedDedupRejected: true, junctionRejected: true, concurrentWritersReuseObject: true,
      switchesOnSameObjects: true, alphaAndProgressiveIdentity: true,
      timings: { formats: await compareIngest('formats', names, ingestPairs || 1) } };
  }
  assert.deepEqual(offline(['history', ...pathArgs(source), '--persistence', 'dsh', '--dsh-install', install]), saved);
  const resumed = await rust(source, 'Describe the first image again.', [], body => assert.deepEqual(mediaBytes(body), hashes));
  assert.equal(resumed.requests, 1);
  if (nativeAvailable) {
    assert.equal(resumed.workers, 0);
    nativeImages.defaultResumeUsesNoNode = true;
  }
  const sourcePath = offline(['stat', ...pathArgs(source)]).location.path;
  const before = digest(readFileSync(sourcePath));
  offline(['export-headless', ...pathArgs(source), '--output-data-dir', copied]);
  const patch = join(root, 'headless.patch.yml');
  const writePatch = data => writeFileSync(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  ]));
  const dsh = resolve(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
  const verifyMedia = body => assert.deepEqual(mediaBytes(body), hashes);
  const official = prompt => execute(process.execPath, [dsh, '--profile', 'headless', '--patch', patch, '--session-id', id, prompt], verifyMedia);
  writePatch(copied);
  const original = await official('Read the same images in Headless.');
  assert.equal(original.stdout, 'Image fixture passed.');
  assert.equal(original.requests, 1);
  const resumedCopy = await rust(copied, 'Return to Rust.', [], body => assert.deepEqual(mediaBytes(body), hashes));
  assert.equal(resumedCopy.requests, 1);
  assert.equal(digest(readFileSync(sourcePath)), before);
  if (ingestAvailable) {
    const directory = join(root, 'native-admission-session');
    const nativeCopy = join(root, 'native-ingest-exported');
    const nativeHome = join(root, 'native-admission');
    offline(['export-headless', ...pathArgs(directory), '--output-data-dir', nativeCopy]);
    writePatch(nativeCopy);
    const nativePrefix = offline(['history', ...pathArgs(nativeCopy)]).events;
    const verify = body => assert.deepEqual(mediaBytes(body), hashes.slice(0, 4));
    const originalRead = await execute(process.execPath, [dsh, '--profile', 'headless', '--patch', patch,
      '--session-id', id, 'Read the Rust-ingested objects.'], verify, 0, { DSH_HOME: nativeHome });
    assert.equal(originalRead.requests, 1);
    const rustRead = await rust(nativeCopy, 'Continue with the same Rust-ingested objects.', [], verify, 0, { DSH_HOME: nativeHome });
    assert.equal(rustRead.requests, 1);
    assert.equal(rustRead.workers, 0);
    assert.deepEqual(offline(['history', ...pathArgs(nativeCopy)]).events.slice(0, nativePrefix.length), nativePrefix);
    nativeIngest.officialAndRustResume = true;
  }

  const textOnly = await rust(copied, 'Continue with a text model.', ['--model', 'deepseek-v4-pro'], body => {
    assert.equal(media(body).length, 0);
    assert.equal(body.messages.flatMap(message => message.content).filter(block => block.text?.startsWith('[image omitted')).length, files.length);
  });
  assert.equal(textOnly.stdout, 'Image fixture passed.');
  const missing = await rust(copied, 'Missing objects must fail locally.', [], () => assert.fail('HTTP request on missing attachment'), 1,
    { DSH_HOME: join(root, 'missing-home') });
  assert.equal(missing.requests, 0);
  const failed = join(root, 'failed');
  const invalid = await rust(failed, 'Reject invalid bytes.', ['--attach-image', '红.png', '--attach-image', 'bad.png'],
    () => assert.fail('HTTP request on invalid attachment'), 1);
  assert.match(invalid.stderr, /unsupported image type/);
  assert.equal(existsSync(failed), false);
  const text = await rust(join(root, 'text'), 'Text-only session.', [], body => assert.equal(media(body).length, 0));
  assert.equal(text.workers, 0);
  if (!trials) {
    const raw = Buffer.alloc(512 * 512 * 3);
    let state = 4769;
    for (let i = 0; i < raw.length; i++) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      raw[i] = state & 255;
    }
    const name = '多页.png';
    await sharp(raw, { raw: { width: 512, height: 512, channels: 3 } }).png().toFile(join(cwd, name));
    const large = join(root, 'paged');
    let encoded;
    const request = await rust(large, 'Verify paged image IPC.', ['--attach-image', name, ...forceDshIngest], body => {
      assert.equal(media(body).length, 1);
      encoded = media(body)[0].source.data;
      assert.ok(encoded.length > 512 * 1024);
    });
    assert.equal(request.requests, 1);
    assert.equal(request.workers, 1);
    const ref = offline(['history', ...pathArgs(large)]).events.find(event => event.type === 'user/message').data.content[1].attachment;
    const expected = await context.attachments.readImageRequest(ref, adapter.resolveRequestImageTarget(target, ref));
    assert.deepEqual(Buffer.from(encoded, 'base64'), Buffer.from(expected.data));
    const limits = join(root, 'limited.patch.yml');
    writeFileSync(limits, JSON.stringify([
      { id: 'image-offload', disabled: true },
      { id: 'llm-deepseek', config: { maxInlineRequestImageBytes: 1024, inlineImageOffloadByteQuantum: 1024 } },
    ]));
    const profile = join(root, 'limited.json');
    writeFileSync(profile, JSON.stringify({ dshInstall: install, dshProfile: { name: 'headless', home, patches: [limits] } }));
    const limited = await rust(large, 'Reject oversize inline requests.', ['--profile', profile],
      () => assert.fail('oversize inline image reached HTTP'), 1);
    assert.match(limited.stderr, /DeepSeek Messages base64 request images exceed the route budget/);
    assert.equal(limited.requests, 0);
    pagedImage = { encodedBytes: encoded.length, inlineBudgetRejectsBeforeHttp: true, originalProjectionBytesEqual: true };
    if (nativeAvailable) {
      nativeImages.timings.large = await compareStored(large, 'large', mediaBytes(requests.find(body =>
        media(body).some(block => block.source.data === encoded))), nativePairs || 1);
    }
    if (ingestAvailable) {
      nativeIngest.timings.large = await compareIngest('large', [name], ingestPairs || 1);
    }
    if (phasePairs) {
      const pauseMs = 125;
      const warmups = 2;
      const samples = { fresh: [], resume: [] };
      const verify = body => assert.deepEqual(media(body).map(block => block.source.data), [encoded]);
      for (let i = -warmups; i < phasePairs; i++) {
        for (const side of i % 2 ? ['resume', 'fresh'] : ['fresh', 'resume']) {
          const directory = join(root, `phase-${side}-${i}`);
          const upload = side === 'fresh';
          if (!upload) cpSync(large, directory, { recursive: true });
          await setTimeout(pauseMs);
          const flags = [...(upload ? ['--attach-image', name, ...forceDshIngest] : []),
            ...(nativeAvailable ? ['--image-projection', 'dsh'] : [])];
          const row = await rust(directory, 'Describe the large image.', flags, verify, 0,
            upload ? { DSH_HOME: join(root, `fresh-home-${i}`) } : {});
          assert.equal(row.requests, 1);
          assert.equal(row.stdout, 'Image fixture passed.');
          assert.equal(row.workers, 1);
          assert.equal(row.phases.imageWorkerOpen.calls, 1);
          assert.equal(row.phases.imageSave.calls, Number(upload));
          assert.equal(row.phases.imageProject.calls, 1);
          if (i >= 0) samples[side].push({
            totalMs: row.elapsedMs, firstMs: row.firstMs, ipc: row.ipc[0], phases: row.phases, tree: row.tree,
          });
        }
      }
      const summarize = values => {
        const sorted = values.toSorted((a, b) => a - b);
        return { p50: sorted[Math.ceil(phasePairs * .5) - 1], p95: sorted[Math.ceil(phasePairs * .95) - 1] };
      };
      largeImagePhases = { trials: phasePairs, warmups, pauseMs, encodedBytes: encoded.length,
        sameWireImage: true, diagnosticBuild: true,
        workloads: Object.fromEntries(Object.entries(samples).map(([side, rows]) => [side, {
          totalMs: summarize(rows.map(row => row.totalMs)),
          firstMs: summarize(rows.map(row => row.firstMs)),
          ipcReceivedBytes: summarize(rows.map(row => row.ipc.receivedBytes)),
          ...(job && { peakCommitBytes: summarize(rows.map(row => row.tree.peakCommitBytes)) }),
          phases: Object.fromEntries(['imageWorkerOpen', 'imageSave', 'imageProject', 'requestJson', 'httpPost'].map(phase =>
            [phase, summarize(rows.map(row => row.phases[phase].totalMs))])),
          samples: rows,
        }])),
      };
    }
  }
  assert.deepEqual(errors, []);
  if (trials) {
    const warmups = 2;
    const samples = { rust: [], dsh: [] };
    const filesBefore = fileCalls;
    const prompt = 'Continue from the same normalized images.';
    const seed = offline(['history', ...pathArgs(source)]);
    for (let index = 0; index < warmups + trials; index++) {
      const order = index % 2 === 0 ? ['dsh', 'rust'] : ['rust', 'dsh'];
      for (const side of order) {
        const directory = join(root, `bench-${side}-${index}`);
        cpSync(source, directory, { recursive: true });
        writePatch(directory);
        const row = side === 'rust' ? await rust(directory, prompt, [], verifyMedia) : await official(prompt);
        assert.equal(row.stdout, 'Image fixture passed.');
        assert.equal(row.requests, 1);
        if (side === 'rust') assert.equal(row.workers, 1);
        const suffix = offline(['history', ...pathArgs(directory)]).events;
        assert.deepEqual(suffix.slice(0, seed.events.length), seed.events);
        assert.equal(suffix.findLast(event => event.type === 'turn/end').data.reason.kind, 'completed');
        assert.equal(suffix.findLast(event => event.type === 'assistant/message').data.message.content[0].text, row.stdout);
        if (index >= warmups) samples[side].push({ elapsedMs: row.elapsedMs, workers: row.workers, tree: row.tree });
      }
    }
    const summarize = values => {
      const sorted = values.toSorted((a, b) => a - b);
      return { p50: sorted[Math.ceil(trials * 0.50) - 1], p95: sorted[Math.ceil(trials * 0.95) - 1] };
    };
    benchmark = { trials, warmups, originalFilesEndpointAttempts: fileCalls - filesBefore,
      scope: 'cold process on copied history with five image occurrences; both send identical normalized inline image bytes to a loopback provider',
      originalFilesFixtureReturns404: true, comparableFeatureSet: false, logsVerified: 2 * trials,
      implementations: Object.fromEntries(Object.entries(samples).map(([name, samples]) => [name, {
        elapsedMs: summarize(samples.map(row => row.elapsedMs)),
        ...(job && { peakCommitBytes: summarize(samples.map(row => row.tree.peakCommitBytes)),
          cpuMs: summarize(samples.map(row => row.tree.kernelCpuMs + row.tree.userCpuMs)) }), samples,
      }])),
    };
  }
} finally {
  await context.fiber.dispose();
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}

const result = JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, platform: process.platform,
  cliSha256: digest(readFileSync(cli)), requestsVerified: requests.length, files: files.length,
  uniqueNormalizedObjects: new Set(refs.map(ref => ref.attachmentId)).size, formats: ['PNG', 'JPEG', 'WebP', 'GIF'],
  originalStoreVerifiesObjects: true, inlineBytesMatchOriginalProjection: true, originalFilesEndpointAttempts: fileCalls,
  restartAndRustToHeadlessToRust: true, missingAndInvalidRejectedBeforeHttp: true, v4ProUsesTextPlaceholder: true,
  nativeTextPathStartsNoNode: true,
  ...(pagedImage && { pagedImage }),
  ...(benchmark && { benchmark }),
  ...(largeImagePhases && { largeImagePhases }),
  ...(nativeImages && { nativeImages }),
  ...(nativeIngest && { nativeIngest }),
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), result);
process.stdout.write(result);
