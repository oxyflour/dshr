import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import {
  existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, symlinkSync, utimesSync, writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';

const [installArg, cliArg, count = '0', report, mode = 'direct'] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH installation and dshr.exe');
const install = resolve(installArg);
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const packages = [
  ['dsh-system-prompt', { personaPrefix: '' }], ['dsh-tools'], ['dsh-tool-executor-native'],
  ['dsh-tool-call-timeout-policy'], ['dsh-subprocess-local'], ['dsh-tool-fs-search'],
];

async function upstream({ workspace, settings, calls, spillRoot, owner = 'fixture' }) {
  const startDir = process.cwd();
  process.chdir(workspace);
  const load = async name => {
    if (name !== 'cordis') assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
    return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
  };
  const { Context } = await load('cordis');
  const context = new Context();
  try {
    context.provide('workingDirectory', { ensure: async () => workspace });
    if (spillRoot) {
      const { default: SpillStore } = await load('dsh-spill-local');
      await context.plugin(SpillStore, { root: spillRoot, cleanupPeriodDays: 0 });
    }
    for (const [name, config] of packages) {
      const module = await load(name);
      await context.plugin(module.default ?? module, name === 'dsh-tool-fs-search' ? settings : config);
    }
    const results = [];
    const toolMs = [];
    for (const { name, arguments: args } of calls) {
      const start = performance.now();
      const result = await context.tools.execute({ signal: new AbortController().signal,
        agent: { id: owner, session: { id: owner, header: { id: owner } } },
        calls: [{ type: 'tool-call', id: 'fixture', name, arguments: JSON.stringify(args) }] });
      toolMs.push(performance.now() - start);
      const settled = result.results[0].result;
      results.push({ text: settled.content[0].text, error: settled.error?.info ?? null, meta: settled.meta ?? null });
    }
    const { resolveRgPath } = await load('dsh-tool-fs-search');
    return { results, toolMs, ripgrep: await resolveRgPath() };
  } finally {
    await context.fiber.dispose();
    process.chdir(startDir);
  }
}

if (cliArg === '--direct') {
  const result = await upstream(JSON.parse(readFileSync(count, 'utf8')));
  process.stdout.write(JSON.stringify(result) + '\n', () => process.exit(0));
  await new Promise(() => {});
}

const cli = resolve(cliArg);
const pairs = Number(count);
assert.ok(Number.isInteger(pairs) && pairs >= 0);
assert.ok(['direct', 'profile', 'profile-spill'].includes(mode));
const root = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(root, { recursive: true });
const scratch = mkdtempSync(join(root, 'dshr-fs-search-'));
const workspace = join(scratch, 'workspace');
const largeWorkspace = join(scratch, 'large-workspace');
const dshHome = join(scratch, 'dsh-home');
let versionTime = 1795924800;
function write(file, text) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
  utimesSync(file, versionTime, versionTime++);
  return file;
}

write(join(workspace, '.git', 'ignored.txt'), 'needle vcs metadata\n');
write(join(workspace, '.ignore'), 'skipped.txt\n');
write(join(workspace, '.hidden.txt'), 'needle hidden\n');
write(join(workspace, 'docs', 'not-a-match.md'), 'ignore this file\n');
write(join(workspace, 'docs', 'skipped.txt'), 'needle ignored\n');
write(join(workspace, 'src', 'notes.txt'), 'needle 🙂 汉字\nneedle second\nneedle third\n');
write(join(workspace, 'src', 'nested', '记录.txt'), 'needle local\n');
const external = write(join(scratch, 'other', 'sentinel.txt'), 'outside-scope-fixture\n');
const ignoredConfig = write(join(scratch, 'ambient.rg'), '--definitely-not-a-valid-option\n');
const binaryEnv = { ...process.env, RIPGREP_CONFIG_PATH: ignoredConfig };
for (const name of Object.keys(binaryEnv)) {
  if (name.toLowerCase() === 'path') delete binaryEnv[name];
}

const glob = (pattern, path) => ({ name: 'glob', arguments: { pattern, path } });
const grep = (pattern, path, include) => ({ name: 'grep', arguments: { pattern, path, include } });
const directScript = fileURLToPath(import.meta.url);

function fixture(name, workdir, settings, calls) {
  return { name, workspace: workdir, settings: { sampleOverCapGlobResults: false, ...settings }, calls };
}

async function runCli(fixture, id, { grants = ['glob', 'grep'], backend = 'rust', override, profileDirectory = id } = {}) {
  const directory = join(scratch, profileDirectory);
  const model = write(join(directory, 'model.json'), JSON.stringify([{ calls: fixture.calls }, { text: ['done'] }]));
  // The isolated upstream search fixtures mount the tool-specific formatter.
  const patches = [{ id: 'tool-fs-search', config: fixture.settings },
    fixture.inlineTokens === undefined ? { id: 'spill-policy', disabled: true }
      : { id: 'spill-policy', config: { maxInlineTokens: fixture.inlineTokens } }];
  if (fixture.spillDisabled) patches.push({ id: 'spill-local', disabled: true });
  if (fixture.spillRoot) patches.push({ id: 'spill-local', config: { root: fixture.spillRoot } });
  const patch = write(join(directory, 'patch.yml'), JSON.stringify(patches));
  const profile = write(join(directory, 'profile.json'), JSON.stringify({ dataDir: 'sessions', dshInstall: install,
    dshProfile: { name: 'headless', home: dshHome, patches: [patch] },
    plugins: { 'tool-fs-search': backend } }));
  const flags = ['--session', id, '--workspace', fixture.workspace, '--profile', profile];
  const start = performance.now();
  const child = spawn(cli, ['run', ...flags, '--script', model, '--fs-search',
    ...(override ? ['--search-backend', override] : []),
    ...grants.flatMap(name => ['--allow-tool', name]), '--json', '--', 'Search fixture.'], {
    env: (override ?? backend) === 'rust' ? binaryEnv : { ...process.env, RIPGREP_CONFIG_PATH: ignoredConfig },
    stdio: ['ignore', 'pipe', 'pipe'], timeout: 35_000,
  });
  const closed = once(child, 'close');
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', data => { stderr += data; });
  let started;
  const results = [];
  const toolMs = [];
  const events = [];
  for await (const line of createInterface({ input: child.stdout })) {
    const time = performance.now();
    const { event } = JSON.parse(line);
    if (event) events.push(event);
    if (event?.type === 'tool/call') started = { time, seq: event.seq };
    if (event?.type !== 'tool/result') continue;
    assert.ok(started);
    assert.deepEqual(event.sourceEventSeqs, [started.seq]);
    toolMs.push(time - started.time);
    results.push({ text: event.data.message.content[0].text, error: event.data.error ?? null, meta: event.data.meta ?? null });
  }
  const [code] = await closed;
  const elapsed = performance.now() - start;
  assert.equal(code, 0, stderr);
  assert.equal(results.length, fixture.calls.length);
  return { results, toolMs, exitMs: elapsed, flags, events };
}

function history(flags) {
  const result = spawnSync(cli, ['history', ...flags, '--persistence', 'dsh'],
    { encoding: 'utf8', timeout: 15_000, maxBuffer: 24 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}

async function seedDirectory(fixture, id, directory) {
  const load = name => import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
  const [{ Context }, { default: Sessions }, persistence] = await Promise.all([
    load('cordis'), load('dsh-session'), load('dsh-session-persistence-jsonl'),
  ]);
  const context = new Context();
  try {
    await context.plugin(Sessions);
    await context.plugin(persistence, { root: join(scratch, id, 'sessions'), compression: 'zstd' });
    const time = 1795924800000;
    const writer = await context.sessionPersistence.create({ id, version: 4, cwd: fixture.workspace,
      createdAt: time, isSeeded: false, delegationDepth: 0 });
    try {
      const event = { seq: 0, type: 'working-directory/change', time, data: { cwd: directory } };
      await writer.append([event]);
      return event;
    } finally {
      await writer.close();
    }
  } finally {
    await context.fiber.dispose();
  }
}

const defaults = fixture('defaults', workspace, {}, [
  glob('*.txt'), glob('src/*.txt'), glob('*.txt', join(workspace, 'src', 'nested')), glob('*.txt', '.git'),
  glob('*.none'), grep('needle', 'src/notes.txt', '*.{txt,md}'), grep('not present', 'src/notes.txt'),
  grep('[', 'src/notes.txt'), grep('needle', 'src/notes.txt', '!*.txt'), glob('   '),
]);
const capped = fixture('capped', workspace, { sampleOverCapGlobResults: true, globMaxResults: 2, grepMaxMatches: 2,
  grepMaxLineBytes: 9, searchMetaMaxBytes: 70 }, [glob('*.txt'), grep('needle', 'src/notes.txt')]);
capped.spillDisabled = true;
const overflow = fixture('overflow', workspace, { rawOutputMaxBytes: 90 }, [grep('needle', 'src/notes.txt')]);
const timeout = fixture('timeout', workspace, { timeoutMs: 1 }, [glob('*.txt')]);
let ripgrep;
for (const probe of [defaults, capped, overflow, timeout]) {
  const original = await upstream(probe);
  const rust = await runCli(probe, probe.name);
  assert.deepEqual(rust.results, original.results, probe.name + ' Rust');
  const fallback = await runCli(probe, probe.name + '-dsh', { backend: 'dsh' });
  assert.deepEqual(fallback.results, original.results, probe.name + ' DSH');
  ripgrep = original.ripgrep;
  if (probe === defaults) {
    const actual = history(rust.flags).events.filter(event => event.type === 'tool/result');
    assert.deepEqual(actual.map(event => event.data.meta ?? null), rust.results.map(result => result.meta));
  }
}
const junction = join(workspace, 'junction');
let junctionVerified = false;
try {
  symlinkSync(dirname(external), junction, 'junction');
  junctionVerified = true;
} catch (error) {
  if (!['EPERM', 'EACCES'].includes(error.code) || process.env.DSHR_REQUIRE_TEST_JUNCTION === '1') throw error;
}
const denied = fixture('denied', workspace, {}, [
  grep('outside-scope-fixture', external), grep('outside-scope-fixture', '../other'),
  ...(junctionVerified ? [grep('outside-scope-fixture', 'junction')] : []), glob('*.txt'),
]);
const scoped = await runCli(denied, denied.name, { grants: ['grep'] });
assert.deepEqual(scoped.results.map(result => result.error?.code), [
  'SEARCH_PATH_DENIED', 'SEARCH_PATH_DENIED', ...(junctionVerified ? ['SEARCH_PATH_DENIED'] : []), 'TOOL_DENIED',
]);
assert.deepEqual((await runCli(denied, 'denied-dsh', { backend: 'dsh', grants: ['grep'] })).results, scoped.results);

const activeDirectory = join(workspace, 'src', 'nested');
const rootMarker = write(join(workspace, 'workdir.txt'), 'needle root\n');
write(join(activeDirectory, 'workdir.txt'), 'needle nested\n');
const moved = fixture('moved', workspace, {}, [
  grep('needle', 'workdir.txt'), grep('needle', '../../workdir.txt'), grep('needle', rootMarker), glob('*.txt'),
]);
const originalMoved = await upstream({ ...moved, workspace: activeDirectory });
const seed = await seedDirectory(moved, 'switched', activeDirectory);
for (const [index, override] of ['rust', undefined, 'rust'].entries()) {
  const result = await runCli(moved, 'switched', { backend: 'dsh', override });
  assert.deepEqual(result.results, originalMoved.results);
  assert.equal(result.events[0].data.turn, index + 1);
  const reopened = history(result.flags);
  assert.equal(reopened.header.cwd, workspace);
  assert.deepEqual(reopened.events[0], seed);
  assert.deepEqual(reopened.events.slice(-result.events.length), result.events);
}

const missing = fixture('missing-dir', workspace, {}, [grep('needle', 'workdir.txt'), grep('needle', 'workdir.txt')]);
const deniedDirectory = fixture('outside-dir', workspace, {}, [grep('outside-scope-fixture', 'sentinel.txt')]);
for (const backend of ['rust', 'dsh']) {
  const missingId = 'missing-dir-' + backend;
  await seedDirectory(missing, missingId, join(workspace, 'removed-directory'));
  const restored = await runCli(missing, missingId, { backend });
  assert.ok(restored.results.every(result => !result.error && result.text.includes('needle root')));
  assert.deepEqual(restored.events.filter(event => event.type === 'working-directory/change').map(event => event.data.cwd), [workspace]);
  const persisted = history(restored.flags);
  assert.equal(persisted.events.filter(event => event.type === 'working-directory/change').length, 2);
  const outsideId = 'outside-dir-' + backend;
  await seedDirectory(deniedDirectory, outsideId, dirname(external));
  const outside = await runCli(deniedDirectory, outsideId, { backend });
  assert.equal(outside.results[0].error?.code, 'SEARCH_PATH_DENIED');
  assert.ok(!outside.events.some(event => event.type === 'working-directory/change'));
}

write(join(workspace, 'large-unicode.txt'), 'needle ' + '汉🙂'.repeat(120000) + '\n');
const chunked = fixture('chunked', workspace, { grepMaxLineBytes: 1_200_000 }, [grep('needle', 'large-unicode.txt')]);
const nativeHuge = await runCli(chunked, 'rust-chunked');
const originalHuge = await runCli(chunked, 'dsh-chunked', { backend: 'dsh' });
assert.deepEqual(originalHuge.results, nativeHuge.results);
assert.ok(Buffer.byteLength(originalHuge.results[0].text) > 800_000);
const boundedSearch = { ...chunked, spillRoot: join(scratch, 'general-spill'), inlineTokens: 320 };
const fullSearchSha = createHash('sha256').update(nativeHuge.results[0].text).digest('hex');
for (const backend of ['rust', 'dsh']) {
  const { results: [result] } = await runCli(boundedSearch, 'generic-spill-' + backend, { backend });
  assert.equal(result.error, null);
  assert.deepEqual(result.meta, nativeHuge.results[0].meta);
  const footer = /Full formatted result stored at: (.+?)\. Use read with offset\/limit/.exec(result.text);
  assert.ok(footer, result.text.slice(-250));
  assert.equal(createHash('sha256').update(readFileSync(footer[1])).digest('hex'), fullSearchSha);
}

const spillWorkspace = join(scratch, 'spill-workspace');
write(join(spillWorkspace, 'first.txt'), 'needle α\nneedle ' + '汉🙂'.repeat(120000) + '\nneedle omitted-tail\n');
write(join(spillWorkspace, 'second.txt'), 'another file\n');
const owner = 'search-spill';
const lockedRoot = join(scratch, 'locked-spill');
const sharedRoot = join(scratch, 'shared-spill');
assert.ok(!existsSync(sharedRoot));
const cappedWithSpill = { ...fixture('capped-with-spill', spillWorkspace,
  { globMaxResults: 1, grepMaxMatches: 1, grepMaxLineBytes: 1_200_000 },
  [glob('*.txt'), grep('needle', 'first.txt')]), owner };

function spillDirectory(root, session) {
  return join(root, 'session-' + createHash('sha256').update(session).digest('hex').slice(0, 12));
}

function readSpill(result, root, session = owner) {
  assert.equal(result.error, null);
  assert.equal(result.meta.truncated, true);
  const notice = /Full (?:sorted|grep) result stored at: (.+?)\. Use [^\n]+within it\./.exec(result.text);
  assert.ok(notice, result.text.slice(-250));
  const path = notice[1];
  assert.equal(dirname(path), spillDirectory(root, session));
  const content = readFileSync(path);
  return { path, content, normalized: { ...result, text: result.text.replace(notice[0], '<stored-result>') } };
}

const locked = await upstream({ ...cappedWithSpill, spillRoot: lockedRoot });
const expectedSpill = locked.results.map(result => readSpill(result, lockedRoot));
assert.equal(expectedSpill[0].content.toString('utf8'), 'first.txt\nsecond.txt');
assert.equal(expectedSpill[1].content.toString('utf8'), 'Found 3 matches\n\nfirst.txt\nLine 1: needle α\nLine 2: needle ' +
  '汉🙂'.repeat(120000) + '\nLine 3: needle omitted-tail');
const native = await runCli({ ...cappedWithSpill, spillRoot: sharedRoot }, owner, { backend: 'dsh', override: 'rust' });
const nativeSpills = native.results.map(result => readSpill(result, sharedRoot));
const compatible = await runCli({ ...cappedWithSpill, spillRoot: sharedRoot,
  calls: [...cappedWithSpill.calls, grep('omitted-tail', nativeSpills[1].path)] }, owner, { backend: 'dsh' });
const compatibleSpills = compatible.results.slice(0, 2).map(result => readSpill(result, sharedRoot));
assert.equal(compatible.results[2].error, null);
assert.ok(compatible.results[2].text.includes('needle omitted-tail'));
for (const actual of [nativeSpills, compatibleSpills]) {
  for (let index = 0; index < expectedSpill.length; index++) {
    assert.deepEqual(actual[index].normalized, expectedSpill[index].normalized);
    assert.deepEqual(actual[index].content, expectedSpill[index].content);
  }
}
const resumed = await runCli({ ...cappedWithSpill, spillRoot: sharedRoot,
  calls: [grep('omitted-tail', compatibleSpills[1].path)] }, owner, { backend: 'dsh', override: 'rust' });
assert.ok(resumed.results[0].text.includes('needle omitted-tail'));
assert.equal(resumed.results[0].error, null);
const previous = [...native.events, ...compatible.events, ...resumed.events];
assert.deepEqual(history(resumed.flags).events.slice(-previous.length), previous);
assert.equal(readdirSync(dirname(nativeSpills[0].path)).length, 4);

for (const backend of ['rust', 'dsh']) {
  const other = await runCli({ ...cappedWithSpill, spillRoot: sharedRoot,
    calls: [grep('omitted-tail', compatibleSpills[1].path), glob('*.txt', dirname(compatibleSpills[1].path))] },
  'non-owner-' + backend, { backend });
  assert.deepEqual(other.results.map(result => result.error?.code), ['SEARCH_PATH_DENIED', 'SEARCH_PATH_DENIED']);
  const duplicateId = await runCli({ ...cappedWithSpill, spillRoot: sharedRoot,
    calls: [grep('omitted-tail', compatibleSpills[1].path)] }, owner,
  { backend, profileDirectory: 'separate-profile-' + backend });
  assert.equal(duplicateId.results[0].error?.code, 'SEARCH_PATH_DENIED');
}

const blockedRoot = write(join(scratch, 'regular-file'), 'not a directory');
const blocked = { ...cappedWithSpill, spillRoot: blockedRoot };
const lockedBlocked = await upstream(blocked);
for (const backend of ['rust', 'dsh']) {
  const result = await runCli(blocked, 'failed-spill-' + backend, { backend });
  assert.deepEqual(result.results, lockedBlocked.results);
  assert.ok(result.results.every(result => !result.error && result.text.includes('could not be saved')));
}
const defaultSpill = await runCli(cappedWithSpill, 'default-spill');
assert.ok(defaultSpill.results.every(result => result.text.includes(join(scratch, 'default-spill', 'sessions', 'search-results'))));
for (const persistence of ['rust', 'dsh']) {
  const listing = spawnSync(cli, ['list', '--profile', join(scratch, 'default-spill', 'profile.json'), '--persistence', persistence],
    { encoding: 'utf8', timeout: 15_000 });
  assert.ifError(listing.error);
  assert.equal(listing.status, 0, listing.stderr);
  assert.deepEqual(JSON.parse(listing.stdout).map(item => item.header.id), ['default-spill']);
}

if (junctionVerified) {
  const linkedOwner = 'linked-spill';
  const linkedRoot = join(scratch, 'linked-store');
  const outsideDir = join(scratch, 'linked-target');
  const forgedName = 'aabbccddeeff-grep-results.txt';
  const sentinel = 'needle outside spill fixture';
  write(join(outsideDir, forgedName), sentinel);
  mkdirSync(linkedRoot);
  const linked = spillDirectory(linkedRoot, linkedOwner);
  symlinkSync(outsideDir, linked, 'junction');
  for (const backend of ['rust', 'dsh']) {
    const callback = await runCli({ ...cappedWithSpill, spillRoot: linkedRoot,
      calls: [glob('*.txt'), grep('needle', join(linked, forgedName))] }, linkedOwner, { backend });
    assert.ok(callback.results[0].text.includes('could not be saved'));
    assert.equal(callback.results[1].error?.code, 'SEARCH_PATH_DENIED');
  }
  assert.deepEqual(readdirSync(outsideDir), [forgedName]);
  assert.equal(readFileSync(join(outsideDir, forgedName), 'utf8'), sentinel);
}

const measured = [];
const warmups = pairs ? 2 : 0;
if (pairs) {
  for (let index = 0; index < 4096; index++) {
    const file = join(largeWorkspace, 'dir-' + Math.floor(index / 128), 'sample-' + index + '.txt');
    write(file, 'needle fixture 😀\nother line\n');
  }
  const large = fixture('large', largeWorkspace, {}, [
    glob('*.txt'), grep('needle', join('dir-0', 'sample-17.txt')),
  ]);
  large.spillDisabled = mode !== 'profile-spill';
  const payload = write(join(scratch, 'large.json'), JSON.stringify(large));
  function runOriginal() {
    const start = performance.now();
    const got = spawnSync(process.execPath, [directScript, install, '--direct', payload],
      { env: { ...process.env, RIPGREP_CONFIG_PATH: ignoredConfig }, encoding: 'utf8', timeout: 35_000 });
    const elapsed = performance.now() - start;
    assert.ifError(got.error);
    assert.equal(got.status, 0, got.stderr);
    const result = JSON.parse(got.stdout);
    assert.equal(result.ripgrep, ripgrep);
    return { ...result, exitMs: elapsed };
  }
  for (let index = -warmups; index < pairs; index++) {
    const runProfile = backend => runCli(large, 'large-' + backend + '-' + index,
      { backend: 'dsh', ...(backend === 'rust' ? { override: 'rust' } : {}) });
    const runDsh = () => mode === 'direct' ? runOriginal() : runProfile('dsh');
    let original;
    let rust;
    if (index % 2 === 0) {
      original = await runDsh();
      rust = await runProfile('rust');
    } else {
      rust = await runProfile('rust');
      original = await runDsh();
    }
    if (large.spillDisabled) {
      assert.deepEqual(rust.results, original.results);
    } else {
      const inspectSpill = (result, backend) => {
        const session = 'large-' + backend + '-' + index;
        return readSpill(result.results[0], join(scratch, session, 'sessions', 'search-results'), session);
      };
      const before = inspectSpill(original, 'dsh');
      const after = inspectSpill(rust, 'rust');
      assert.deepEqual(before.normalized, after.normalized);
      assert.deepEqual(before.content, after.content);
      assert.deepEqual(rust.results[1], original.results[1]);
    }
    assert.equal(rust.results[0].meta.total, 4096);
    if (index >= 0) measured.push({ rustMs: rust.exitMs, originalMs: original.exitMs,
      rustToolMs: rust.toolMs, originalToolMs: original.toolMs });
  }
}

function quantiles(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const at = fraction => sorted[Math.ceil(fraction * sorted.length) - 1];
  return { p50: at(0.5), p95: at(0.95) };
}
const result = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, arch: process.arch,
  cliSha256: createHash('sha256').update(readFileSync(cli)).digest('hex'),
  ripgrepVersion: spawnSync(ripgrep, ['--version'], { encoding: 'utf8' }).stdout.trim().split('\n')[0].trim(),
  compatibleCases: [defaults, capped, overflow, timeout].reduce((sum, fixture) => sum + fixture.calls.length, 0),
  junctionVerified,
  profileSwitch: { turns: ['rust', 'dsh', 'rust'], sameHistory: true, originalReadback: true,
    restoredDirectory: true, missingDirectoryReset: true, outsideDirectoryDenied: true,
    chunkedUnicodeResultBytes: Buffer.byteLength(originalHuge.results[0].text) },
  spill: {
    exactLockedStoreBytes: true, normalizedTextAndMetadataEqual: true,
    globBytes: expectedSpill[0].content.length, grepBytes: expectedSpill[1].content.length,
    sameSessionCrossBackendGrep: true, distinctSessionDenied: true, sameIdOtherProfileDenied: true, stableSessionLocations: true,
    originalHistoryReadback: true, disabledBackendAndStorageFailure: true, lazyDefaultRoot: true,
    noImpactOnSessionListing: true, offStoreJunctionDenied: junctionVerified, genericTextBudgetOnBothBackends: true,
  },
  verified: ['defaults, ordered glob results and VCS exclusion', 'unicode line cuts and bounded persisted metadata',
    'search errors, timeout and result caps', 'canonical workspace and denied tool calls',
    'native execution with Node absent from PATH', 'original persistence reads the search metadata'],
  ...(pairs ? { pairs, warmups, files: 4096, spillEnabledDuringTimings: mode === 'profile-spill', scope: mode !== 'direct'
    ? 'same mixed CLI, profile settings, ripgrep, two queries, authorization, output and persistence; Rust rendering vs original DSH plugin'
    : 'same packaged ripgrep, same two queries and rendered results, isolated original tool host vs Rust CLI with persistence',
    comparisons: measured, summary: Object.fromEntries(['rust', 'original'].map(name => [name, {
      exitMs: quantiles(measured.map(sample => sample[name + 'Ms'])),
      globMs: quantiles(measured.map(sample => sample[name + 'ToolMs'][0])),
      grepMs: quantiles(measured.map(sample => sample[name + 'ToolMs'][1])),
    }])) } : {}),
};
const output = JSON.stringify(result, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
