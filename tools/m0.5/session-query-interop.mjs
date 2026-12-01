import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { setTimeout as pause } from 'node:timers/promises';

const [installed, cliArg, report, count = '21'] = process.argv.slice(2);
assert.ok(installed && cliArg, 'pass the locked DSH installation and dshr executable');
const [installation, exe] = [installed, cliArg].map(path => resolve(path));
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
function load(name) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, name === 'cordis' ? '4.1.0' : version);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
}
const { Context } = await load('cordis');
const { default: Sessions, SessionId } = await load('dsh-session');
const persistence = await load('dsh-session-persistence-jsonl');
const { default: Query } = await load('dsh-session-query-sqlite');
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 1);
const help = spawnSync(exe, ['--help'], { encoding: 'utf8', timeout: 10000 });
assert.equal(help.status, 0, help.stderr);
const nativeAvailable = help.stdout.includes('--query-backend');
const phaseExe = process.env.DSHR_QUERY_PHASE_EXE && resolve(process.env.DSHR_QUERY_PHASE_EXE);
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const withoutPath = Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toLowerCase() !== 'path'));
withoutPath.Path = '';
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const scratch = await mkdtemp(join(parent, 'dshr-query-'));
const a = join(scratch, '工作区甲');
const b = join(scratch, '工作区乙');
await Promise.all([mkdir(a), mkdir(b)]);
const time = 1795924800000;
const req = (op, ...args) => ({ op, args });

function transcript({ title, turn = 1, start = 0, text = 'catalog needle 中文索引 😀' }) {
  const rows = [];
  const event = (type, data, extra = {}) => {
    const seq = start + rows.length;
    rows.push({ type, seq, time: time + seq, data, ...extra });
  };
  const step = { turn, step: 1 };
  event('turn/start', { turn });
  event('step/start', step);
  event('user/message', { id: 'u' + turn, role: 'user', source: { kind: 'user' },
    content: [{ type: 'text', text }] }, { surfaceOp: 'append' });
  event('assistant/message', { ...step, stream: [], message: { id: 'a' + turn, role: 'assistant',
    source: { kind: 'model', provider: 'fixture', model: 'test' },
    content: [{ type: 'text', text: 'Assistant confirms the catalog needle.' }] } }, { surfaceOp: 'append' });
  if (title) event('session/title', { title, messageSeqs: [], source: { kind: 'user' } });
  event('step/end', step);
  event('turn/end', { turn, reason: { kind: 'completed' } });
  return rows;
}
async function seed(store, id, cwd, index, events, parentSession) {
  const handle = await store.create({
    id, cwd, createdAt: time + index, version: 4, isSeeded: false, delegationDepth: 0,
    ...(parentSession ? { parentSession } : {}),
  });
  try {
    await handle.append(events);
  } finally {
    await handle.close();
  }
}
async function withOriginal(root, compression, config, use) {
  const context = new Context();
  try {
    await context.plugin(Sessions);
    await context.plugin(persistence.default ?? persistence, { root, compression });
    await context.plugin(Query, config);
    return await use(context.sessionPersistence, context.sessionQuery);
  } finally {
    await context.fiber.dispose();
  }
}
async function profile(name, root, config, disabled) {
  const patch = join(scratch, name + '.yml');
  const path = join(scratch, name + '.json');
  await writeFile(patch, JSON.stringify([{ id: 'session-query-sqlite', config, disabled }]));
  await writeFile(path, JSON.stringify({ dataDir: root, dshInstall: installation,
    dshProfile: { name: 'headless', home: join(scratch, 'dsh-home'), patches: [patch] } }));
  return ['--profile', path];
}
function normalize(value) {
  return JSON.parse(JSON.stringify(value, (_, item) => item instanceof Error
    ? { name: item.name, code: item.code, message: item.message } : item));
}
async function direct(query, request) {
  try {
    return normalize({ ok: true, result: (await query[request.op](...request.args)) ?? null });
  } catch (error) {
    return normalize({ ok: false, error });
  }
}
async function client(flags) {
  const child = spawn(exe, ['query', ...flags], {
    stdio: ['pipe', 'pipe', 'pipe'], env: { ...process.env, DSHR_BENCH_IPC: '1' },
  });
  const done = once(child, 'close');
  const deadline = setTimeout(() => child.kill(), 180_000);
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  return {
    async send(request) {
      const at = performance.now();
      child.stdin.write((typeof request === 'string' ? request : JSON.stringify(request)) + '\n');
      const line = await lines.next();
      assert.ok(!line.done, stderr);
      const milliseconds = performance.now() - at;
      return { reply: JSON.parse(line.value), milliseconds };
    },
    async close() {
      child.stdin.end();
      const [code] = await done;
      clearTimeout(deadline);
      assert.equal(code, 0, stderr);
      return readMarkers(stderr, 'DSHR_NODE_IPC');
    },
  };
}
function readMarkers(stderr, name) {
  return stderr.split(/\r?\n/).filter(line => line.startsWith(name + ' '))
    .map(line => JSON.parse(line.slice(name.length + 1)));
}
function one(flags, request, { emptyPath = false, program = exe, measureTree = false } = {}) {
  const at = performance.now();
  const wrapper = measureTree && meter;
  const args = ['query', ...flags];
  const proc = spawnSync(wrapper || program, wrapper ? [program, ...args] : args, {
    input: JSON.stringify(request) + '\n', encoding: 'utf8', timeout: 30_000, maxBuffer: 64 * 1024 * 1024,
    env: { ...(emptyPath ? withoutPath : process.env), DSHR_BENCH_IPC: '1' },
  });
  const milliseconds = performance.now() - at;
  assert.ifError(proc.error);
  assert.equal(proc.status, 0, proc.stderr);
  const ipc = readMarkers(proc.stderr, 'DSHR_NODE_IPC');
  const [phases] = readMarkers(proc.stderr, 'DSHR_AGENT_PHASES');
  const [tree] = readMarkers(proc.stderr, 'DSHR_PROCESS_TREE');
  if (wrapper) assert.ok(tree, proc.stderr);
  return { reply: JSON.parse(proc.stdout), milliseconds, ipc, phases, tree };
}
function summarize(samples) {
  const sorted = samples.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(trials * .50) - 1], p95: sorted[Math.ceil(trials * .95) - 1], samples };
}
async function measure(ops, expected) {
  const keys = Object.keys(ops);
  const samples = Object.fromEntries(keys.map(key => [key, []]));
  for (let index = -2; index < trials; index++) {
    for (const key of index % 2 === 0 ? keys : keys.toReversed()) {
      const { reply, milliseconds } = await ops[key]();
      assert.deepEqual(reply, expected);
      if (index >= 0) samples[key].push(milliseconds);
    }
  }
  return Object.fromEntries(keys.map(key => [key, summarize(samples[key])]));
}

const root = join(scratch, 'sessions');
const sqlite = join(scratch, 'query-cache.sqlite');
const config = { path: ':memory:', openAt: 'first-search', maxLimit: 20 };
const onDisk = await profile('on-disk', root, { ...config, path: sqlite });
const inMemory = await profile('memory', root, config);
const startupSqlite = join(scratch, 'startup.sqlite');
const onStartup = await profile('startup', root, { ...config, path: startupSqlite, openAt: 'startup' });
const disabledProfile = await profile('disabled', root, config, true);
const fallback = ['--persistence', 'dsh'];
const defaultFor = directory => ['--data-dir', directory, '--dsh-install', installation];
const defaultFlags = defaultFor(root);
const strict = ['--query-backend', 'rust'];
const originalQuery = ['--query-backend', 'dsh'];
const first = transcript({ title: '目录查询甲' });
const second = transcript({ title: '目录查询乙' });
const exact = [
  req('listSessions'),
  req('filterSessions', [{ kind: 'cwd', values: [a] }]),
  req('readSession', 'alpha'),
  req('readTitle', 'alpha'),
  req('readTitleSnapshot', 'alpha'),
  req('readTitleSnapshots', ['alpha', 'beta', 'missing', 'alpha']),
  req('listEvents', 'alpha'),
  req('filterEvents', 'alpha', [{ kind: 'text', text: '中文索引' }]),
  req('readSurface', 'alpha'),
  req('traceSession', 'alpha'),
  req('traceEvent', { sessionId: 'alpha', seq: 2 }),
  req('readEvent', { sessionId: 'alpha', seq: 2, before: 1, after: 2 }),
  req('readEvent', { sessionId: 'missing', seq: 0 }),
];
const search = req('searchSessions', { query: 'catalog needle', limit: 20 });
let nativeApi;
const timings = await withOriginal(root, 'none', config, async (store, oracle) => {
  await seed(store, 'alpha', a, 0, first);
  await seed(store, 'beta', b, 1, second, 'alpha');
  await seed(store, 'gamma', a, 2, transcript({}));
  const originalHashes = async () => {
    const files = (await store.list()).map(entry => entry.location.path).sort();
    return Promise.all(files.map(async path => createHash('sha256').update(await readFile(path)).digest('hex')));
  };
  const before = await originalHashes();
  const native = await client(onDisk);
  const original = await client([...inMemory, ...fallback]);
  try {
    for (const request of exact) {
      const expected = await direct(oracle, request);
      assert.deepEqual((await native.send(request)).reply, expected, request.op);
      assert.deepEqual((await original.send(request)).reply, expected, request.op);
    }
    await assert.rejects(access(sqlite), { code: 'ENOENT' });
    const queryFile = join(scratch, 'query.jsonl');
    await writeFile(queryFile, '\uFEFF' + JSON.stringify(req('listSessions')) + '\n');
    assert.deepEqual(one([...onStartup, '--request', queryFile], req('listSessions')).reply,
      await direct(oracle, req('listSessions')));
    await access(startupSqlite);
    const disabled = spawnSync(exe, ['query', ...disabledProfile, '--request', queryFile], {
      encoding: 'utf8', timeout: 10_000,
    });
    assert.ifError(disabled.error);
    assert.equal(disabled.status, 1, disabled.stderr);
    assert.match(disabled.stderr, /session-query-sqlite is disabled/);
    assert.equal((await native.send('{invalid')).reply.error.code, 'INVALID_QUERY_REQUEST');
    assert.equal((await native.send(req('observeSession', 'alpha'))).reply.error.code, 'INVALID_QUERY_REQUEST');
    assert.equal(one(defaultFlags, search).reply.error.code, 'SESSION_QUERY_SEARCH_DISABLED');
    const sessionRequest = req('searchSessions', { query: 'catalog needle', limit: 1 });
    const eventRequest = req('searchEvents', { sessionId: 'alpha', query: 'catalog needle', limit: 1 });
    let sessionCursor;
    for (const base of [sessionRequest, eventRequest]) {
      const page = (await native.send(base)).reply;
      const reference = await direct(oracle, base);
      assert.ok(page.ok, JSON.stringify(page.error));
      assert.ok(page.result.nextCursor);
      if (base.op === 'searchSessions') sessionCursor = page.result.nextCursor;
      assert.ok(reference.result.nextCursor);
      const stripCursor = ({ items, session }) => ({ items, session });
      assert.deepEqual(stripCursor(page.result), stripCursor(reference.result));
      const advance = (cursor) => ({ ...base, args: [{ ...base.args[0], cursor }] });
      const next = (await native.send(advance(page.result.nextCursor))).reply;
      assert.equal(next.ok, true);
      const expected = await direct(oracle, advance(reference.result.nextCursor));
      assert.deepEqual(stripCursor(next.result), stripCursor(expected.result));
      const rejected = (await original.send(advance(page.result.nextCursor))).reply;
      assert.equal(rejected.ok, false);
      assert.match(rejected.error.code, /CURSOR/);
    }
    const filtered = req('searchSessions', { query: '中文索引', sessionFilters: [{ kind: 'cwd', values: [b] }] });
    const found = (await native.send(filtered)).reply;
    assert.deepEqual(found, await direct(oracle, filtered));
    assert.equal(found.result.items[0].header.id, 'beta');
    await access(sqlite);
    assert.deepEqual(await originalHashes(), before);
    const writer = await store.open(SessionId('alpha'), 'write');
    try {
      await writer.append(transcript({ turn: 2, start: first.length, text: 'incremental index newly committed' }));
    } finally {
      await writer.close();
    }
    const stale = (await native.send(req('searchSessions', { ...sessionRequest.args[0], cursor: sessionCursor }))).reply;
    assert.equal(stale.ok, false);
    assert.match(stale.error.code, /CURSOR/);
    const incremental = req('searchSessions', { query: 'newly committed' });
    const updated = (await native.send(incremental)).reply;
    assert.deepEqual(updated, await direct(oracle, incremental));
    assert.equal(updated.result.items[0].header.id, 'alpha');
    const expected = await direct(oracle, search);
    assert.equal(expected.result.items.length, 3);
    const memory = await client(inMemory);
    let resident;
    try {
      resident = await measure({
        nativeStore: () => memory.send(search),
        originalStore: () => original.send(search),
        async directOriginal() {
          const start = performance.now();
          const reply = await direct(oracle, search);
          return { reply, milliseconds: performance.now() - start };
        },
      }, expected);
    } finally {
      await memory.close();
    }
    const coldList = await measure({
      nativeStore: () => one(defaultFlags, req('listSessions')),
      originalStore: () => one([...defaultFlags, ...fallback], req('listSessions')),
    }, await direct(oracle, req('listSessions')));
    assert.deepEqual(one(onDisk, search).reply, expected);
    return { resident, coldList };
  } finally {
    await Promise.all([native.close(), original.close()]);
  }
});

const wideRoot = join(scratch, 'large-zstandard');
const payload = '甲😀'.repeat(1_250_000);
let wideTiming;
await withOriginal(wideRoot, 'zstd', config, async (store, oracle) => {
  await seed(store, 'wide', a, 0, transcript({ text: payload }));
  const request = req('readEvent', { sessionId: 'wide', seq: 2, before: 0, after: 0 });
  const flags = ['--data-dir', wideRoot, '--dsh-install', installation];
  const expected = await direct(oracle, request);
  assert.deepEqual(one(flags, request).reply, expected);
  assert.deepEqual(one([...flags, ...fallback], request).reply, expected);
  if (nativeAvailable) {
    const surface = req('readSurface', 'wide');
    const expected = await direct(oracle, surface);
    assert.ok(expected.result.events.some(event => event.data.content?.[0]?.text === payload));
    wideTiming = await measureBackends(wideRoot, surface, expected);
    const edited = transcript({ text: 'old visible text' });
    const after = structuredClone(edited[2]);
    after.data.id = 'replacement';
    after.data.content[0].text = '最终可见文本 😀';
    after.surfaceOp = { op: 'replace', startSeq: 2, endSeq: 2 };
    after.sourceEventSeqs = [2];
    edited.splice(3, 0, after);
    edited.forEach((event, seq) => Object.assign(event, { seq, time: time + seq }));
    await seed(store, 'replacement', a, 1, edited);
    const request = req('readSurface', 'replacement');
    const expectedEdit = await direct(oracle, request);
    assert.deepEqual(expectedEdit.result.events.map(event => event.seq), [3, 4]);
    const loaded = one(['--data-dir', wideRoot, ...strict], request, { emptyPath: true });
    assert.deepEqual(loaded.reply, expectedEdit);
    assert.deepEqual(loaded.ipc, []);
  }
});

async function measureBackends(directory, request, expected) {
  const flags = defaultFor(directory);
  const functionFor = backend => one(backend === 'rust'
    ? ['--data-dir', directory, ...strict] : [...flags, ...originalQuery],
  request, { emptyPath: backend === 'rust', measureTree: true });
  const samples = { rust: [], dsh: [] };
  const pauseMs = 125;
  for (let i = -2; i < trials; i++) {
    for (const backend of i % 2 ? ['dsh', 'rust'] : ['rust', 'dsh']) {
      if (trials > 1) await pause(pauseMs);
      const { reply, milliseconds, ipc, tree } = functionFor(backend);
      assert.deepEqual(reply, expected);
      assert.equal(ipc.length, backend === 'rust' ? 0 : 1);
      if (i >= 0) samples[backend].push({ milliseconds, ipc: ipc[0], tree });
    }
  }
  const phases = phaseExe ? Object.fromEntries(['rust', 'dsh'].map(backend => {
    const { reply, phases, ipc } = one(backend === 'rust'
      ? ['--data-dir', directory, ...strict] : [...flags, ...originalQuery],
    request, { program: phaseExe, emptyPath: backend === 'rust' });
    assert.deepEqual(reply, expected);
    assert.ok(phases && (backend === 'rust' ? phases.queryNative.calls : phases.queryOriginal.calls) === 1);
    return [backend, { ...phases, ipc }];
  })) : undefined;
  return { ...Object.fromEntries(Object.entries(samples).map(([backend, rows]) => [backend, {
    totalMs: summarize(rows.map(row => row.milliseconds)),
    ...(meter && { peakCommitBytes: summarize(rows.map(row => row.tree.peakCommitBytes)) }),
    samples: rows,
  }])), phases, pauseMs: trials > 1 ? pauseMs : 0 };
}

if (nativeAvailable) {
  const never = { path: ':memory:', openAt: 'never' };
  const flags = ['--data-dir', root, ...strict];
  await withOriginal(root, 'none', never, async (store, oracle) => {
    const requests = [
      ...exact.filter(({ op }) => ['listSessions', 'filterSessions', 'readTitle', 'readTitleSnapshot',
        'readTitleSnapshots', 'readSurface'].includes(op)),
      req('readTitle', 'gamma'), req('readTitleSnapshot', 'gamma'), req('readTitle', 'missing'),
      req('readSurface', 'missing'), req('readTitleSnapshots', []),
      req('filterSessions', [{ kind: 'parent', values: [null] }, { kind: 'availability', values: ['persisted'] },
        { kind: 'created-at', from: time + 1.5, to: time + 2 }]),
      req('filterSessions', [{ kind: 'availability', values: ['live'] }]),
      req('filterSessions', [{ kind: 'id', values: ['alpha'] }, { kind: 'cwd', values: [a, b] }]),
      req('filterSessions', [{ kind: 'created-at', from: 20, to: 10 }]),
      req('filterSessions', [{ kind: 'availability', values: ['bogus'] }]),
      req('filterSessions', [{ kind: 'missing-field' }]),
      req('filterSessions', [{ kind: 'parent', values: [1] }]),
      req('searchSessions', {}), req('searchEvents', {}),
    ];
    const files = (await store.list()).map(entry => entry.location.path).sort();
    const before = await Promise.all(files.map(path => readFile(path)));
    for (const request of requests) {
      const found = one(flags, request, { emptyPath: true });
      assert.deepEqual(found.reply, await direct(oracle, request), request.op);
      assert.deepEqual(found.ipc, []);
    }
    assert.deepEqual(await Promise.all(files.map(path => readFile(path))), before);
    const initial = (await store.open(SessionId('alpha'), 'write'));
    try {
      const log = await initial.read();
      const seq = log.events.length;
      await initial.append([{ type: 'session/title', seq, time: time + 1000,
        data: { title: '模型标题', messageSeqs: [2], source: { kind: 'provider', provider: 'test-title',
          model: { provider: 'deepseek-official', model: 'deepseek-flash' } } } }]);
    } finally {
      await initial.close();
    }
    const updatedTitle = req('readTitleSnapshot', 'alpha');
    const observed = one(flags, updatedTitle, { emptyPath: true });
    assert.equal(observed.reply.result.title.title, '模型标题');
    assert.deepEqual(observed.reply, await direct(oracle, updatedTitle));
    const unmounted = one(flags, req('readEvent', { sessionId: 'alpha', seq: 2 }), { emptyPath: true });
    assert.equal(unmounted.reply.error.code, 'SESSION_QUERY_ORIGINAL_REQUIRED');
    assert.deepEqual(unmounted.ipc, []);
    const catalogue = req('listSessions');
    assert.deepEqual(one(['--data-dir', join(scratch, 'empty')], catalogue, { emptyPath: true }).reply, { ok: true, result: [] });
    const profileFlags = await profile('native-never', root, never);
    const profiled = one(profileFlags, catalogue, { emptyPath: true });
    assert.deepEqual(profiled.reply, await direct(oracle, catalogue));
    assert.deepEqual(profiled.ipc, []);
    const mixed = await client(defaultFlags);
    try {
      for (const request of [catalogue, req('readEvent', { sessionId: 'alpha', seq: 2 }), catalogue]) {
        assert.deepEqual((await mixed.send(request)).reply, await direct(oracle, request));
      }
    } finally {
      const ipc = await mixed.close();
      assert.equal(ipc.length, 1);
    }
    const titles = req('readTitleSnapshots', ['alpha', 'beta', 'missing', 'alpha']);
    nativeApi = { checks: requests.length, emptyPath: true, mixedBackends: true, bytesUnaffected: true,
      committedTitleUpdateVisible: true, largeAndReplacedZstandardSurfaceEqual: true,
      timings: {
        coldCatalog: await measureBackends(root, catalogue, await direct(oracle, catalogue)),
        coldTitles: await measureBackends(root, titles, await direct(oracle, titles)),
        wideSurface: wideTiming,
      } };
    await seed(store, 'same-time', b, 1, transcript({}));
    const ties = one(defaultFlags, catalogue);
    assert.deepEqual(ties.reply, await direct(oracle, catalogue));
    assert.equal(ties.ipc.length, 1);
    assert.equal(one(flags, catalogue, { emptyPath: true }).reply.error.code, 'SESSION_QUERY_ORIGINAL_REQUIRED');
    nativeApi.localeTieUsesOriginal = true;

    const restarted = first.slice(0, -2);
    await seed(store, 'interrupted', a, 100, restarted);
    const coldSurface = req('readSurface', 'interrupted');
    const recovered = one(defaultFlags, coldSurface);
    assert.deepEqual(recovered.reply, await direct(oracle, coldSurface));
    assert.equal(recovered.ipc.length, 1);
    assert.equal(one(flags, coldSurface, { emptyPath: true }).reply.error.code, 'SESSION_QUERY_ORIGINAL_REQUIRED');
    assert.equal(recovered.reply.result.capturedThroughSeq, restarted.length + 1);
    nativeApi.interruptedSurfaceUsesOriginal = true;
  });
}

const output = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, trials, warmups: 2,
  cliSha256: createHash('sha256').update(await readFile(exe)).digest('hex'),
  exactChecks: exact.length, openAtNever: true, lazyFileIndex: true,
  startupFileIndex: true, disabledPluginRejected: true, utf8BomRequestFile: true,
  crossWorkspaceAndEventSearch: true, chineseSearch: true, originalCursorSemantics: true, committedRevisionInvalidatesCursor: true,
  newRevisionIndexed: true, sameProfileFallback: true, unchangedLogs: true,
  largeZstandardBodyBytes: Buffer.byteLength(payload), timings, nativeApi,
}, null, 2) + '\n';
if (report) await writeFile(resolve(report), output);
else process.stdout.write(output);
