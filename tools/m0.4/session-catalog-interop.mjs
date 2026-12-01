import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { appendFile, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { constants, zstdCompressSync } from 'node:zlib';

const [install, cli, count = '0', workerRoot, workerMode] = process.argv.slice(2);
assert.ok(install && cli, 'pass DSH installation and dshr');
const require = createRequire(resolve(install, 'package.json'));
const baseline = require('@deepseek-ai/dsh/package.json').version;
assert.equal(baseline, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, baseline);
const upstream = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, persistence] = await Promise.all([
  upstream('cordis'), upstream('dsh-session'), upstream('dsh-session-persistence-jsonl'),
]);

async function backend(root, mode, use) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root, compression: mode });
    return await use(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

if (cli === '--original-list') {
  const result = await backend(workerRoot, workerMode, (store) => store.list());
  process.stdout.write(JSON.stringify(result) + '\n', () => process.exit(0));
  await new Promise(() => {});
}

const scratch = await mkdtemp(join(tmpdir(), 'dshr-catalog-interop-'));
const workA = join(scratch, '工作区甲 😀');
const workB = join(scratch, '工作区乙');
await Promise.all([mkdir(workA), mkdir(workB)]);
const script = fileURLToPath(new URL('../m0.2/scripted-model.json', import.meta.url));
const time = 1795924800000;
const encode = (str) => str.split('').map((unit) => /^[a-zA-Z0-9_.-]$/.test(unit) ? unit
  : `~${unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`).join('');
const project = (cwd) => cwd === undefined ? '_no-cwd'
  : `--${encode(cwd.replace(/[\\/:]+/g, '-').replace(/^-+/, '')).slice(0, 251)}--`;
const compressed = (mode, bytes) => mode === 'zstd'
  ? zstdCompressSync(bytes, { params: { [constants.ZSTD_c_checksumFlag]: 1 } })
  : Buffer.from(bytes);
const suffix = (mode) => mode === 'zstd' ? '.jsonl.zstd' : '.jsonl';
const logical = (id, cwd, extra = {}) => ({
  id, cwd, version: 4, createdAt: time, delegationDepth: 0, isSeeded: false, ...extra,
});

async function fixture(root, mode, meta, version = 4, options = {}) {
  const { isSeeded, ...fields } = meta;
  const header = { type: 'session', ...fields, version,
    ...(version <= 1 ? isSeeded ? { seedLength: 0 } : {} : { isSeeded }) };
  const generation = version === 0 ? 'session' : `session.v${version}`;
  const path = join(root, project(meta.cwd), encode(options.directoryId ?? meta.id),
    (options.filename ?? generation) + suffix(mode));
  let head = compressed(mode, options.invalidHeader ?? (JSON.stringify(header) + '\n'));
  if (options.badChecksum) {
    head = Buffer.from(head);
    head[head.length - 1] ^= 1;
  }
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, head);
  if (options.body !== undefined) await appendFile(path, compressed(mode, options.body));
  return path;
}

function launch(executable, args, expected = 0, cwd = workB) {
  const result = spawnSync(executable, args, { cwd, encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  if (expected === 0) {
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  }
  assert.notEqual(result.status, 0);
  return result.stderr;
}

const native = (command, root, args = [], expected = 0) =>
  launch(resolve(cli), [command, '--data-dir', root, ...args], expected);
const session = (id) => ['--session', id];
const ordered = (entries) => [...entries].sort((a, b) => a.header.id.localeCompare(b.header.id));

async function assertParity(root, mode) {
  return backend(root, mode, async (store) => {
    const original = ordered(await store.list());
    const rust = ordered(native('list', root));
    assert.deepEqual(rust, original);
    for (const entry of original) {
      const { id } = entry.header;
      assert.deepEqual(native('stat', root, session(id)), await store.stat(SessionId(id)));
    }
    return rust;
  });
}

try {
  const cases = [];
  const benchmarks = [];
  for (const mode of ['none', 'zstd']) {
    const root = join(scratch, mode);
    await backend(root, mode, async (store) => {
      const handle = await store.create(logical('继续 😀', workA));
      try {
        await handle.append([{ seq: 0, time, type: 'session/title',
          data: { title: '旧标题', source: { kind: 'user' }, messageSeqs: [] } }]);
      } finally {
        await handle.close();
      }
    });
    for (const version of [0, 1, 2, 3]) {
      await fixture(root, mode, logical(`old-${version}`, workA, {
        ...(version === 0 ? { isSeeded: true, parentSession: 'outer' } : {}),
      }), version, { body: 'catalog does not decode event rows\n' });
    }
    await fixture(root, mode, logical('unknown-cwd'));
    await fixture(root, mode, logical('body-is-corrupt', workB), 4, { body: 'invalid event row\n' });
    const invalid = await fixture(root, mode, logical('invalid-header', workB), 4, {
      invalidHeader: 'invalid header\n', badChecksum: mode === 'zstd',
    });
    await fixture(root, mode, logical('future', workA), 3);
    await fixture(root, mode, logical('future', workA), 5);
    await fixture(root, mode, logical('only-uppercase', workB), 4, { filename: 'Session.V4' });
    await fixture(root, mode, logical('only-leading-zero', workB), 4, { filename: 'session.v04' });

    const before = await assertParity(root, mode);
    assert.equal(before.length, 7);
    assert.equal(before.find((entry) => entry.header.id === 'old-0').header.isSeeded, true);
    assert.equal(native('stat', root, session('unknown')), null);
    await backend(root, mode, async (store) => {
      await assert.rejects(store.stat(SessionId('future')), /v5/);
      const message = native('stat', root, session('future'), 1);
      assert.match(message, /format v5 requires a newer reader/);
      if (mode === 'zstd') {
        await assert.rejects(store.stat(SessionId('invalid-header')), /header frame failed validation/);
        assert.match(native('stat', root, session('invalid-header'), 1), /corrupt Zstandard session header/);
      } else {
        assert.equal(await store.stat(SessionId('invalid-header')), undefined);
        assert.equal(native('stat', root, session('invalid-header')), null);
      }
    });
    const previous = before.find((entry) => entry.header.id === 'old-0');
    await appendFile(invalid, '\n');
    const after = await assertParity(root, mode);
    assert.notEqual(after.find((entry) => entry.header.id === 'old-0').revision, previous.revision);
    assert.equal(after.find((entry) => entry.header.id === 'unknown-cwd').revision,
      before.find((entry) => entry.header.id === 'unknown-cwd').revision);

    const found = native('history', root, session('继续 😀'));
    assert.equal(found.header.cwd, workA);
    assert.equal(native('history', root, session('unknown-cwd')).header.cwd, undefined);
    await backend(root, mode, async (store) => {
      const handle = await store.open(SessionId('继续 😀'), 'read');
      try {
        assert.deepEqual(found.events, (await handle.read()).events);
      } finally {
        await handle.close();
      }
    });
    assert.match(native('history', root, [...session('继续 😀'), '--workspace', workB], 1), /id or workspace/);
    const run = (id) => {
      const result = spawnSync(resolve(cli), ['run', '--data-dir', root, ...session(id),
        '--script', script, '--allow-tool', 'count_chars', '--', '检索后继续'], {
        cwd: workB, encoding: 'utf8', timeout: 20000,
      });
      assert.ifError(result.error);
      assert.equal(result.status, 0, result.stderr);
    };
    run('继续 😀');
    run('native-new');
    const materialized = await assertParity(root, mode);
    assert.equal(materialized.find((entry) => entry.header.id === 'native-new').header.cwd, workB);
    assert.ok(materialized.find((entry) => entry.header.id === 'native-new').location.path.endsWith(suffix(mode)));
    assert.equal(native('history', root, session('继续 😀')).header.cwd, workA);

    const duplicate = await fixture(root, mode, logical('继续 😀', workB));
    await backend(root, mode, async (store) => {
      await assert.rejects(store.list(), /duplicate JSONL session id/);
      await assert.rejects(store.stat(SessionId('继续 😀')), /duplicate JSONL session id/);
    });
    for (const command of ['list', 'stat', 'history']) {
      assert.match(native(command, root, command === 'list' ? [] : session('继续 😀'), 1), /duplicate JSONL session id/);
    }
    await rm(duplicate);

    const mixed = await fixture(root, mode === 'none' ? 'zstd' : 'none', logical('other-encoding', workA));
    await backend(root, mode, (store) => assert.rejects(store.list(), /configured for compression/));
    assert.match(native('list', root, [], 1), /mixed encodings/);
    assert.match(native('stat', root, session('继续 😀'), 1), /mixed encodings/);
    await rm(mixed);
    const flat = join(root, project(workA), 'flat' + suffix(mode));
    await writeFile(flat, '');
    await backend(root, mode, (store) => assert.rejects(store.list(), /unsupported flat-file layout/));
    assert.match(native('list', root, [], 1), /unsupported flat-file/);
    await rm(flat);
    cases.push({ mode, matchedInitialSnapshots: before.length, matchedFinalSnapshots: materialized.length,
      revisionsMatch: true, historicalCorpusRevisionChanges: true, bodyNotRead: true,
      validV0ThroughV4: true, resumeAcrossWorkspaces: true, newSessionUsesRootEncoding: true,
      duplicateIdsRejected: true, futureSkippedByList: true, invalidHeaderDiagnostic: true,
      uncanonicalGenerationIgnored: true, mixedEncodingAndFlatLayoutRejected: true });

    const pairs = Number(count);
    if (pairs > 0) {
      const benchRoot = join(scratch, `bench-${mode}`);
      await Promise.all(Array.from({ length: 96 }, (_, i) => fixture(benchRoot, mode,
        logical(`bench-${i}`, i % 2 === 0 ? workA : workB))));
      const large = await fixture(benchRoot, mode, logical('large-body', workA));
      // The body is intentionally unreadable, including for Zstandard. A lightweight
      // query has no reason to touch it after the independently valid header.
      const bytes = 8 * 1024 * 1024;
      await appendFile(large, Buffer.alloc(bytes, 0x5e));
      const measure = (engine) => {
        const start = performance.now();
        const value = engine === 'rust' ? native('list', benchRoot)
          : launch(process.execPath, [fileURLToPath(import.meta.url), resolve(install),
            '--original-list', '0', benchRoot, mode]);
        return { ms: performance.now() - start, value: ordered(value) };
      };
      const samplesMs = { rust: [], original: [] };
      for (let i = -1; i < pairs; i++) {
        const order = i % 2 === 0 ? ['rust', 'original'] : ['original', 'rust'];
        const first = measure(order[0]);
        const second = measure(order[1]);
        assert.equal(first.value.length, 97);
        assert.deepEqual(first.value, second.value);
        if (i >= 0) {
          samplesMs[order[0]].push(first.ms);
          samplesMs[order[1]].push(second.ms);
        }
      }
      function median(samples) {
        const sorted = [...samples].sort((a, b) => a - b);
        return (sorted[Math.floor((sorted.length - 1) / 2)] + sorted[Math.floor(sorted.length / 2)]) / 2;
      }
      benchmarks.push({ mode, pairs, sessions: 97, largestBodyBytes: bytes, samplesMs,
        medianMs: { rust: median(samplesMs.rust), original: median(samplesMs.original) } });
    }
  }
  assert.deepEqual(native('list', join(scratch, 'absent')), []);
  assert.equal(native('stat', join(scratch, 'absent'), session('any')), null);
  console.log(JSON.stringify({ baseline, node: process.version, platform: process.platform, cases,
    benchmarkScope: 'cold process start, list headers, serialize matching snapshots, and exit',
    benchmarks }, null, 2));
} finally {
  await rm(scratch, { recursive: true, force: true });
}
