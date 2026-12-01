import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, readdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { arch, release, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { setTimeout } from 'node:timers/promises';
import { mountSessionProjections } from '../../crates/plugin-host/src/projections.mjs';
import { completedTextHistory, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, executable, output, workerMode, rootArg] = process.argv.slice(2);
assert.ok(installArg && executable && output);
const install = resolve(installArg), cli = resolve(executable);
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
async function load(name) {
  const pkg = '@deepseek-ai/' + name;
  assert.equal(require(pkg + '/package.json').version, name === 'cordis' ? '4.1.0' : version);
  return import(pathToFileURL(require.resolve(pkg)));
}
const session = 'cached-projection-fixture';
const keys = ['title', 'workingDirectory', 'todos'];
const tagged = 'PROJECTION_CACHE_FIXTURE ';
const root = rootArg ?? await mkdtemp(join(tmpdir(), 'dshr-projection-cache-'));
const data = join(root, 'sessions'), storage = join(root, 'storage');
const file = join(storage, 'session_projcache', 'sessions', session + '.json');
const workspace = join(root, '工作区');
const beforeTitle = '原版保存的标题', afterTitle = 'Rust 续写的标题';

function run(program, args, options = {}) {
  const result = spawnSync(program, args, { encoding: 'utf8', timeout: 25_000, maxBuffer: 4 * 1024 * 1024,
    ...options });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr + '\n' + result.stdout);
  return result.stdout;
}

async function worker() {
  const stored = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(session, 'read');
    try {
      return { events: (await handle.read()).events, header: handle.header, inheritedEventCount: handle.inheritedEventCount };
    } finally { await handle.close(); }
  });
  const [{ Context }, { default: Sessions, Session, SessionId }] = await Promise.all([
    load('cordis'), load('dsh-session'),
  ]);
  const context = new Context();
  try {
    await context.plugin(Sessions);
    const registry = await mountSessionProjections(context, load);
    const start = performance.now();
    for (const [name, config] of [
      ['dsh-storage'], ['dsh-storage-json', { root: storage }], ['dsh-storage-domain', { backend: 'json' }],
      ['dsh-session-projection-cache', { writeEveryEvents: 200, writeIntervalMs: 5000 }],
    ]) {
      const module = await load(name);
      await context.plugin(module.default ?? module, config);
    }
    const storageAndCacheMountMs = performance.now() - start;
    const { header, events, inheritedEventCount } = stored;
    const prepared = Session.fromRestore(SessionId(session), events, header, inheritedEventCount, 'detached');
    const cache = context.sessionProjectionCache;
    let writeMs;
    if (workerMode === 'write') {
      const begin = performance.now();
      cache.coldSnapshot(header, inheritedEventCount, events);
      // The original plugin's cold write-back publishes to its cache only after durable storage.
      while (!cache.cachedSnapshot(header, keys) && performance.now() - begin < 2000) await setTimeout(5);
      assert.ok(cache.cachedSnapshot(header, keys), 'the original package did not persist the cold checkpoint');
      writeMs = performance.now() - begin;
    }
    const cached = cache.cachedSnapshot(header, keys) ?? null;
    const cold = cache.hydratePrepared(prepared, events);
    const expected = registry.restore({}, events, 0, header, inheritedEventCount).snapshot;
    assert.deepEqual(cold, expected);
    return { cached, cold, storageAndCacheMountMs, writeMs };
  } finally {
    await context.fiber.dispose();
  }
}

if (workerMode) {
  assert.ok(['write', 'reload'].includes(workerMode));
  process.stdout.write(tagged + JSON.stringify(await worker()) + '\n');
} else {
  await mkdir(workspace);
  const history = completedTextHistory(1000);
  history.push({ seq: history.length, time: history.at(-1).time + 1, type: 'session/title',
    data: { title: beforeTitle, source: { kind: 'user' }, messageSeqs: [] } });
  await withDshHistory(install, data, 'zstd', store => writeHistory(store, session, workspace, history));
  const execute = mode => {
    const stdout = run(process.execPath, [fileURLToPath(import.meta.url), install, cli, resolve(output), mode, root]);
    const line = stdout.split(/\r?\n/).find(row => row.startsWith(tagged));
    assert.ok(line, 'the original package returned no checkpoint result');
    return JSON.parse(line.slice(tagged.length));
  };
  const snapshot = () => JSON.parse(run(cli, ['projections', '--data-dir', data, '--session', session],
    { env: { ...Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toLowerCase() !== 'path')), Path: '' } }));
  const first = execute('write');
  const saved = JSON.parse(await readFile(file, 'utf8'));
  assert.equal(saved.version, 7);
  assert.equal(saved.record.identity.formatVersion, 4);
  assert.equal(saved.record.rows.title.seq, first.cached.asOfSeq);
  const reopened = execute('reload');
  assert.deepEqual(reopened.cached, first.cached);
  assert.equal(reopened.cached.values.title, beforeTitle);
  assert.deepEqual(reopened.cold, snapshot());

  run(cli, ['title', '--data-dir', data, '--session', session, '--dsh-install', install, '--rename', afterTitle], { cwd: workspace });
  const advanced = execute('reload');
  assert.equal(advanced.cached.values.title, beforeTitle);
  assert.equal(advanced.cold.values.title, afterTitle);
  assert.ok(advanced.cold.asOfSeq > advanced.cached.asOfSeq);
  assert.deepEqual(advanced.cold, snapshot());
  const stat = JSON.parse(run(cli, ['stat', '--data-dir', data, '--session', session]));
  const committedLog = await readFile(stat.location.path);

  const beyond = Object.fromEntries(Object.entries(saved.record.rows).map(([key, row]) =>
    [key, { ...row, seq: advanced.cold.asOfSeq + 10 }]));
  await writeFile(file, JSON.stringify({ ...saved, record: { ...saved.record, rows: beyond } }));
  const truncated = execute('reload');
  assert.ok(truncated.cached.asOfSeq > truncated.cold.asOfSeq);
  assert.deepEqual(truncated.cold, advanced.cold);

  await writeFile(file, JSON.stringify({ ...saved, record: { ...saved.record,
    identity: { ...saved.record.identity, createdAt: saved.record.identity.createdAt + 1 } } }));
  const wrong = execute('reload');
  assert.equal(wrong.cached, null);
  assert.deepEqual(wrong.cold, advanced.cold);

  await writeFile(file, JSON.stringify({ ...saved, record: { ...saved.record, rows: null } }));
  const broken = execute('reload');
  assert.equal(broken.cached, null);
  assert.deepEqual(broken.cold, advanced.cold);
  assert.ok((await readdir(dirname(file))).some(name => name.startsWith(session + '.json.bak.')));
  assert.deepEqual(await readFile(stat.location.path), committedLog);

  await writeFile(output, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    arch: arch(), windowsBuild: release(), cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    originalPlugins: ['storage', 'storage-json', 'storage-domain', 'session-projection-cache'],
    recordVersion: saved.version, projectionKeys: keys, initialEvents: history.length,
    reopenedOriginalCache: true, originalCacheAcceptsRustAppend: true, rustFreshProjectionMatches: true,
    foreignLifecycleRejected: true, beyondLogWatermarkIgnoredDuringReplay: true,
    corruptRecordBackedUp: true, rebuiltFromLog: true, sourceLogUnchangedByRecovery: true,
    originalColdFoldAndWriteBackMs: first.writeMs, originalStorageAndCacheReopenMs: reopened.storageAndCacheMountMs,
  }, null, 2) + '\n');
}
