import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { constants, zstdCompressSync } from 'node:zlib';

const [install, cli, sampleCount = '0'] = process.argv.slice(2);
assert.ok(install && cli, 'pass the locked DSH installation and dshr');
const require = createRequire(resolve(install, 'package.json'));
const baseline = require('@deepseek-ai/dsh/package.json').version;
assert.equal(baseline, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, baseline);
const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: Sessions, SessionId }, persistence] = await Promise.all([
  load('cordis'), load('dsh-session'), load('dsh-session-persistence-jsonl'),
]);

const scratch = await mkdtemp(join(tmpdir(), 'dshr-profile-'));
const workspace = join(scratch, '会话 profile 😀');
await mkdir(workspace);
const script = fileURLToPath(new URL('../m0.2/scripted-model.json', import.meta.url));
const createdAt = 1795924800000;

async function original(root, compression, use) {
  const ctx = new Context();
  try {
    await ctx.plugin(Sessions);
    await ctx.plugin(persistence, { root, compression });
    return await use(ctx.sessionPersistence);
  } finally {
    await ctx.fiber.dispose();
  }
}

function invoke(command, profile, args = [], expected = 0) {
  const result = spawnSync(resolve(cli), [command, '--profile', profile, ...args], {
    cwd: workspace, encoding: 'utf8', timeout: 50_000, maxBuffer: 64 * 1024 * 1024,
  });
  assert.ifError(result.error);
  if (expected === 0) assert.equal(result.status, 0, result.stderr);
  else assert.notEqual(result.status, 0, result.stdout);
  return expected === 0 ? result.stdout : result.stderr;
}

const session = (id) => ['--session', id];
const engine = (selection) => ['--persistence', selection];
const parsed = (command, profile, args) => JSON.parse(invoke(command, profile, args));
const run = (profile, id, selection, extra = [], path = script, expected = 0) =>
  invoke('run', profile, [...session(id), ...(selection === undefined ? [] : engine(selection)),
    ...extra, '--script', path, '--allow-tool', 'count_chars', '--', '继续读写同一条历史'], expected);
const encode = (str) => str.split('').map((unit) => /^[a-zA-Z0-9_.-]$/.test(unit) ? unit
  : `~${unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`).join('');
const project = `--${encode(workspace.replace(/[\\/:]+/g, '-').replace(/^-+/, '')).slice(0, 251)}--`;

function summary(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  return {
    p50: (sorted[Math.floor((sorted.length - 1) / 2)] + sorted[Math.floor(sorted.length / 2)]) / 2,
    p95: sorted[Math.ceil(sorted.length * 0.95) - 1],
  };
}

try {
  const results = [];
  for (const mode of ['none', 'zstd']) {
    const directory = join(scratch, 'profile-' + mode);
    await mkdir(directory);
    const root = join(directory, 'records');
    const profile = join(directory, 'trial.json');
    const configure = (selection, installation = resolve(install), bom = '') =>
      writeFile(profile, bom + JSON.stringify({ dataDir: 'records', dshInstall: installation,
        plugins: { 'session-persistence-jsonl': selection } }));
    const filename = `session.v4.jsonl${mode === 'zstd' ? '.zstd' : ''}`;
    const id = 'switch-原生原版';

    if (mode === 'none') {
      await original(root, mode, async (store) => {
        const handle = await store.create({ id: 'format-marker', createdAt, cwd: workspace, version: 4,
          delegationDepth: 0, isSeeded: false });
        await handle.flush();
        await handle.close();
      });
    }
    await configure('rust', 'missing-install', '\uFEFF');
    assert.match(run(profile, id), /确认完成/);
    const first = parsed('history', profile, session(id));
    assert.equal(first.events.at(-1).data.turn, 1);
    const file = parsed('stat', profile, session(id)).location.path;
    assert.equal(file, join(root, project, encode(id), filename));
    const before = await readFile(file);
    assert.match(invoke('history', profile, [...session(id), ...engine('dsh')], 1), /executor|package/i);
    assert.deepEqual(await readFile(file), before);

    await configure('dsh');
    assert.deepEqual(parsed('history', profile, session(id)), first);
    assert.equal(parsed('stat', profile, session('missing')), null);
    assert.match(run(profile, id), /确认完成/);
    const second = parsed('history', profile, session(id));
    assert.deepEqual(second.events.slice(0, first.events.length), first.events);
    assert.equal(second.events.at(-1).data.turn, 2);
    assert.deepEqual(parsed('stat', profile, session(id)), parsed('stat', profile, [...session(id), ...engine('rust')]));
    const sort = (entries) => entries.sort((a, b) => a.header.id.localeCompare(b.header.id));
    assert.deepEqual(sort(parsed('list', profile)), sort(parsed('list', profile, engine('rust'))));
    assert.deepEqual(parsed('history', profile, [...session(id), ...engine('rust')]), second);

    const heldBytes = await readFile(file);
    await original(root, mode, async (store) => {
      const handle = await store.open(SessionId(id), 'write');
      try {
        for (const choice of ['rust', 'dsh']) {
          assert.match(run(profile, id, choice, [], script, 1), /writer|owned|lock/i);
        }
        assert.deepEqual(parsed('history', profile, session(id)), second);
      } finally {
        await handle.close();
      }
    });
    assert.deepEqual(await readFile(file), heldBytes);
    assert.match(invoke('history', profile, [...session(id), '--workspace', scratch], 1), /id or workspace/);
    assert.match(run(profile, id, 'rust'), /确认完成/);
    const third = parsed('history', profile, session(id));
    assert.deepEqual(third.events.slice(0, second.events.length), second.events);
    assert.equal(third.events.at(-1).data.turn, 3);
    const rename = parsed('title', profile, [...session(id), '--rename', '原包标题经原包持久化']);
    assert.equal(rename.title, '原包标题经原包持久化');
    const renamed = parsed('history', profile, [...session(id), ...engine('rust')]);
    assert.equal(renamed.events.at(-1).type, 'session/title');

    const legacyId = 'legacy-write';
    const oldFile = join(root, project, encode(legacyId), filename.replace('.v4.', '.v3.'));
    const header = Buffer.from(JSON.stringify({ type: 'session', id: legacyId, cwd: workspace, createdAt,
      version: 3, isSeeded: false, delegationDepth: 0 }) + '\n');
    const oldBytes = mode === 'zstd'
      ? zstdCompressSync(header, { params: { [constants.ZSTD_c_checksumFlag]: 1 } }) : header;
    await mkdir(dirname(oldFile), { recursive: true });
    await writeFile(oldFile, oldBytes);
    const newFile = oldFile.replace('.v3.', '.v4.');
    assert.equal(parsed('stat', profile, session(legacyId)).formatStatus, 'migration-required');
    assert.deepEqual(parsed('history', profile, session(legacyId)).events, []);
    await assert.rejects(access(newFile), { code: 'ENOENT' });
    assert.match(run(profile, legacyId, 'dsh'), /确认完成/);
    assert.deepEqual(await readFile(oldFile), oldBytes);
    assert.equal(parsed('stat', profile, [...session(legacyId), ...engine('rust')]).location.path, newFile);
    assert.deepEqual(parsed('history', profile, [...session(legacyId), ...engine('rust')]),
      parsed('history', profile, session(legacyId)));

    const newId = 'created-by-original';
    assert.match(run(profile, newId, 'dsh'), /确认完成/);
    assert.equal(parsed('stat', profile, [...session(newId), ...engine('rust')]).location.path,
      join(root, project, newId, filename));

    const samples = { rust: [], dsh: [] };
    const pairs = Number(sampleCount);
    for (let i = -1; pairs > 0 && i < pairs; i++) {
      for (const choice of i % 2 === 0 ? ['rust', 'dsh'] : ['dsh', 'rust']) {
        const start = performance.now();
        const result = invoke('history', profile, [...session(id), ...engine(choice)]);
        const elapsed = performance.now() - start;
        assert.deepEqual(JSON.parse(result), renamed);
        if (i >= 0) samples[choice].push(elapsed);
      }
    }
    results.push({ mode, profileRustDshRust: true, rustAndOriginalTurns: 3,
      profileOverrideAndFallbackInstallation: true, utf8BomProfile: true, namespaceAndReadParity: true,
      originalWriterFencesBothChoices: true, titleUsesSameDshPersistence: true,
      existingLegacyOnlyUpgradesOnWrite: true, originalCreatesNativeReadableSession: true,
      ...(pairs > 0 ? { benchmark: { pairs, events: renamed.events.length, samples,
        summary: { rust: summary(samples.rust), dsh: summary(samples.dsh) } } } : {}) });
  }

  const profile = join(scratch, 'profile-zstd', 'trial.json');
  const largeScript = join(scratch, 'large-model.json');
  const text = '原😺"\n'.repeat(430_000);
  await writeFile(largeScript, JSON.stringify([{ text: [text] }]));
  assert.equal(run(profile, 'chunked-unicode', 'dsh', [], largeScript), text + '\n');
  const fromRust = parsed('history', profile, [...session('chunked-unicode'), ...engine('rust')]);
  const fromDsh = parsed('history', profile, session('chunked-unicode'));
  assert.ok(Buffer.byteLength(JSON.stringify(fromDsh.events)) > 8 * 1024 * 1024);
  assert.deepEqual(fromDsh, fromRust);
  assert.equal(fromDsh.events.find(({ type }) => type === 'assistant/message').data.message.content[0].text, text);
  const largeTitle = parsed('title', profile, [...session('chunked-unicode'), ...engine('rust'), '--rename', '长历史标题']);
  assert.equal(largeTitle.title, '长历史标题');
  assert.equal(largeTitle.eventSeq, fromDsh.events.length);
  const afterTitle = parsed('history', profile, session('chunked-unicode'));
  assert.deepEqual(afterTitle.events.slice(0, -1), fromDsh.events);
  assert.equal(afterTitle.events.at(-1).data.title, largeTitle.title);

  const wrongInstall = join(scratch, 'wrong-install');
  const packageDir = join(wrongInstall, 'node_modules', '@deepseek-ai', 'dsh');
  await mkdir(packageDir, { recursive: true });
  await writeFile(join(packageDir, 'package.json'), '{"version":"0.0.0"}');
  assert.match(invoke('list', profile, ['--dsh-install', wrongInstall], 1), /dsh requires 0\.2\.2-rc\.5/);
  console.log(JSON.stringify({ baseline, platform: process.platform, node: process.version, results,
    chunkedUnicodeBytes: Buffer.byteLength(JSON.stringify(fromDsh.events)), chunkedTitleSnapshot: true,
    wrongPackageVersionRejected: true,
    benchmarkScope: 'same dshr history command, cold process, one provider, equivalent output and teardown',
  }, null, 2));
} finally {
  await rm(scratch, { recursive: true, force: true });
}
