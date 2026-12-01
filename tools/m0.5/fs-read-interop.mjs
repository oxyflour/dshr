import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, renameSync, symlinkSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [installArg, exeArg = 'target/release/dshr.exe', report, trialArg = '0'] = process.argv.slice(2);
assert.ok(installArg, 'pass the locked DSH installation');
const trials = Number(trialArg);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const install = resolve(installArg);
const exe = resolve(exeArg);
const release = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, release);
assert.equal(require('@deepseek-ai/cordis/package.json').version, '4.1.0');
const load = name => {
  if (name !== 'cordis') assert.equal(require('@deepseek-ai/' + name + '/package.json').version, release);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
};

const fixtureRoot = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(fixtureRoot, { recursive: true });
const root = mkdtempSync(join(fixtureRoot, 'dshr-fs-read-'));
const workspace = join(root, 'workspace');
const dshHome = join(root, 'dsh-home');
function write(file, content) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, content);
  return file;
}
const local = (name, content) => write(join(workspace, name), content);
const source = local('notes.rs', '\uFEFFfn main() {\r\n    note();\r\n}\r\n\n// last 中文');
local('empty.txt', '');
local('binary.dat', Buffer.from([65, 0, 66]));
local('invalid.txt', Buffer.from([65, 0xff, 66]));
local('cut.md', 'x'.repeat(13) + '😀 beyond\n');
local('bom-only.txt', '\uFEFF');
local('sample-end.txt', 'a'.repeat(8192) + '\0\n');
local('invalid-tail.txt', Buffer.from([0x61, 0x0a, 0xf0, 0x9f, 0x98]));
local('sub\\nested.txt', 'nested needle\nnext\n');
local('wide.txt', ('0123456789ab\t\n').repeat(9));
local('sample-exact.txt', 'a'.repeat(8192 - 4) + '😀');
local('sample-over.txt', 'a'.repeat(8193 - 4) + '😀');
const large = local('large.txt', 'a'.repeat(256 * 1024 - 1) + '😀\r\n' + '你好😀\n'.repeat(1_050_000) + 'untouched tail');
const outside = write(join(root, 'outside', 'sentinel.txt'), 'outside content');
let junctionVerified = false;
try {
  symlinkSync(dirname(outside), join(workspace, 'junction'), 'junction');
  junctionVerified = true;
} catch (error) {
  if (!['EPERM', 'EACCES'].includes(error.code) || process.env.DSHR_REQUIRE_TEST_JUNCTION === '1') throw error;
}
const read = (file_path, offset, limit) => ({ name: 'read', arguments: { file_path, offset, limit } });
const settings = { readLimit: 6, readMaxLineLength: 14, readMaxBytes: 64, readStreamMinSize: 16 };
const calls = [
  read('notes.rs', 1, 1), read(source, 2, 2), read('empty.txt'), read('missing.txt'),
  read('sub'), read('notes.rs', 50), read('notes.rs', 0), read('notes.rs', 1, 7),
  read('binary.dat'), read('invalid.txt'), read('cut.md'), read('wide.txt'),
  read('large.txt', 1_050_001, 2), read('  '), { name: 'read', arguments: { file_path: 1 } },
  read('bom-only.txt'), read('sample-end.txt'), read('invalid-tail.txt', 1, 1),
  read('notes.rs', 1e21), read('notes.rs', 1.5), read('notes.rs', null),
  { name: 'read', arguments: { offset: 'wrong', limit: false } },
  { name: 'read', arguments: { file_path: 'notes.rs', offset: 1, limit: 1, extra: ['allowed'] } },
  read('sample-exact.txt'), read('sample-over.txt'),
];
const copyResult = (text, error, meta) => ({
  text, error: error ? { name: error.name, code: error.code } : null, meta: meta ?? null,
});
const { Context } = await load('cordis');
async function original(inputs, caps, cwd = workspace) {
  const ctx = new Context();
  try {
    ctx.provide('workingDirectory', { ensure: () => cwd });
    for (const [name, config] of [
      ['dsh-fs-local', { cwd }], ['dsh-system-prompt', { personaPrefix: '' }],
      ['dsh-tools'], ['dsh-tool-executor-native'],
      ['dsh-tool-fs', { ...caps, read: true, readImage: false, write: false, edit: false, applyPatch: false }],
    ]) {
      const pkg = await load(name);
      await ctx.plugin(pkg.default ?? pkg, config);
    }
    const [schema] = ctx.tools.selectExecutor().describe(ctx.tools.definitions()).schemas;
    assert.equal(schema.name, 'read');
    const results = [];
    const toolMs = [];
    for (const [index, input] of inputs.entries()) {
      const start = performance.now();
      const { results: [settled] } = await ctx.tools.execute({
        agent: { id: 'fixture', session: { header: { id: 'fixture' } } },
        signal: new AbortController().signal,
        calls: [{ type: 'tool-call', id: String(index), name: input.name, arguments: JSON.stringify(input.arguments) }],
      });
      toolMs.push(performance.now() - start);
      const result = settled.result;
      results.push(copyResult(result.content.map(block => block.text).join('\n'), result.error?.info, result.meta));
    }
    return { schema, toolMs,
      results: JSON.parse(JSON.stringify(results, (_, value) => typeof value === 'string' ? value.toWellFormed() : value)) };
  } finally {
    await ctx.fiber.dispose();
  }
}

function launch(id, steps, { caps = settings, flags = ['--allow-tool', 'read'], expect = 0,
  search, profileRead, noNode = false, standalone = false, overlays = [] } = {}) {
  const dir = join(root, id);
  const model = write(join(dir, 'model.json'), JSON.stringify(steps));
  const patch = write(join(dir, 'tool.patch.yml'), JSON.stringify([{ id: 'tool-fs', config: caps },
    ...(search ? [{ id: 'tool-fs-search', config: { sampleOverCapGlobResults: false, ...search } }] : []),
    ...overlays]));
  const profile = write(join(dir, 'profile.json'), JSON.stringify({ dataDir: 'sessions', dshInstall: install,
    dshProfile: { name: 'headless', home: dshHome, patches: [patch] },
    ...(profileRead ? { plugins: { 'tool-fs': profileRead } } : {}),
  }));
  const options = ['--session', id, '--workspace', workspace,
    ...(standalone ? ['--data-dir', join(dir, 'sessions')] : ['--profile', profile])];
  const env = { ...process.env };
  if (noNode) {
    for (const name of Object.keys(env)) {
      if (name.toLowerCase() === 'path') delete env[name];
    }
  }
  const start = performance.now();
  const output = spawnSync(exe, ['run', ...options, ...flags, '--script', model, '--json', '--', 'Read the fixture.'],
    { env, encoding: 'utf8', timeout: 40_000, maxBuffer: 16 * 1024 * 1024 });
  const elapsed = performance.now() - start;
  assert.ifError(output.error);
  assert.equal(output.status, expect, output.stderr + '\n' + output.stdout.slice(-4000));
  const events = output.stdout.trim().split('\n').filter(Boolean).map(line => JSON.parse(line).event).filter(Boolean);
  const results = events.filter(event => event.type === 'tool/result').map(({ data }) =>
    copyResult(data.message.content[0].text, data.error, data.meta));
  return { events, results, options, elapsed, profile, stderr: output.stderr };
}

const done = { text: ['Fixture done.'] };
const expected = await original(calls, settings);
const round = launch('comparison', [{ calls }, done], { noNode: true });
const bridged = launch('comparison-dsh', [{ calls }, done], { profileRead: 'dsh' });
for (const version of [round, bridged]) {
  assert.equal(version.results.length, calls.length);
  for (const [index, result] of version.results.entries()) {
    assert.deepEqual(result, expected.results[index], JSON.stringify(calls[index]));
  }
}
assert.equal(round.results[12].meta.totalLines, 1_050_002);
assert.ok(round.results[12].text.includes('untouched tail'));
assert.ok(round.results[10].text.includes('�'));
function history(options, persistence = 'dsh') {
  const done = spawnSync(exe, ['history', ...options, '--persistence', persistence],
    { encoding: 'utf8', timeout: 20_000, maxBuffer: 16 * 1024 * 1024 });
  assert.ifError(done.error);
  assert.equal(done.status, 0, done.stderr);
  return JSON.parse(done.stdout);
}
function verifyReadback(options, emitted, persistence) {
  const events = history(options, persistence).events;
  const initialPermissionEvents = [
    { type: 'permission/preset', data: { preset: 'workspace-write' } },
    { type: 'sandbox/mode', data: { mode: 'workspace-write' } },
    { type: 'approval/policy', data: { policy: 'ask' } },
  ];
  assert.deepEqual(events.slice(0, 3).map(({ type, data }) => ({ type, data })), initialPermissionEvents);
  // Profile initialization persists permission state before the CLI event stream opens.
  assert.deepEqual(events.slice(3), emitted);
}
for (const turn of [round, bridged]) {
  for (const persistence of ['rust', 'dsh']) {
    verifyReadback(turn.options, turn.events, persistence);
  }
}

const extensions = await load('dsh-util-code-language');
const languageFiles = [...extensions.CODE_HIGHLIGHT_EXTENSIONS.map(ext => 'fixture.' + ext.toUpperCase()),
  '.env', 'LICENSE', 'file.constructor', 'file.MK'];
for (const name of languageFiles) local(join('languages', name), 'label\n');
const languages = launch('language-hints', [{ calls: languageFiles.map(name => read(join('languages', name))) }, done], { noNode: true });
assert.deepEqual(languages.results.map(result => result.meta.lang), languageFiles.map(extensions.readLangHintForPath));

const denied = launch('denied', [{ calls: [read(source)] }, done], { flags: ['--fs-read'] });
assert.equal(denied.results[0].error.code, 'TOOL_DENIED');
const boundaryCases = [read(outside), read('../outside/sentinel.txt'), read('notes.rs:alternate'),
  ...(junctionVerified ? [read('junction/sentinel.txt'), read('junction/nonexistent.txt')] : [])];
for (const profileRead of ['rust', 'dsh']) {
  const boundary = launch('boundary-' + profileRead, [{ calls: boundaryCases }, done], { profileRead });
  assert.ok(boundary.results.every(result => result.error?.code === 'FS_SANDBOX_DENIED'));
  assert.ok(boundary.results.every(result => !result.text.includes('outside content')));
}

const combined = [{ calls: [{ name: 'grep', arguments: { pattern: 'note\\(', path: 'notes.rs' } }] },
  { calls: [read('notes.rs', 2, 1)] }, done];
for (const searchBackend of ['rust', 'dsh']) {
  const id = 'workflow-' + searchBackend;
  const flags = ['--allow-tool', 'grep', '--allow-tool', 'read', '--search-backend', searchBackend];
  const found = launch(id, combined, { flags: [...flags, '--read-backend', 'rust'], profileRead: 'dsh' });
  const originalProfile = readFileSync(found.profile, 'utf8');
  assert.deepEqual(found.results.map(result => result.error), [null, null]);
  assert.ok(found.results[1].text.includes('2:     note();'));
  const originalRead = launch(id, [{ calls: [read('notes.rs', 3, 1)] }, done], { flags, profileRead: 'dsh' });
  assert.equal(originalRead.events[0].data.turn, 2);
  assert.ok(originalRead.results[0].text.includes('3: }'));
  const resumed = launch(id, [{ calls: [read('notes.rs', 3, 1)] }, done], {
    flags: [...flags, '--read-backend', 'rust'], profileRead: 'dsh',
  });
  assert.equal(resumed.events[0].data.turn, 3);
  assert.deepEqual(resumed.results, originalRead.results);
  assert.equal(readFileSync(resumed.profile, 'utf8'), originalProfile);
  verifyReadback(resumed.options, [...found.events, ...originalRead.events, ...resumed.events]);
}
const standalone = launch('native-no-install', [{ calls: [read('notes.rs', 2, 1)] }, done], { standalone: true, noNode: true });
assert.ok(standalone.results[0].text.includes('2:     note();'));
const activation = [{ calls: [read('notes.rs', 2, 1)] }, done];
const requiredDependency = launch('disabled-tools', activation, {
  profileRead: 'dsh', expect: 1, overlays: [{ id: 'tools', disabled: true }],
});
assert.match(requiredDependency.stderr, /tools is disabled/);
assert.equal(requiredDependency.events.length, 0);
const optionalDependency = launch('disabled-timeout', activation, {
  profileRead: 'dsh', overlays: [{ id: 'timeout-policy', disabled: true }],
});
assert.deepEqual(optionalDependency.results, standalone.results);

const grep = { name: 'grep', arguments: { pattern: '.', path: 'wide.txt' } };
const search = { grepMaxMatches: 1 };
const spilled = launch('spill-reader', [{ calls: [grep] }, done], { search, flags: ['--allow-tool', 'grep'] });
const locator = /Full grep result stored at: (.+?)\. Use grep/.exec(spilled.results[0].text)?.[1];
assert.ok(locator);
assert.ok(readFileSync(locator, 'utf8').includes('Line 9: '));
for (const profileRead of ['rust', 'dsh']) {
  const readSpill = launch('spill-reader', [{ calls: [read(locator, 12, 1)] }, done], { profileRead });
  assert.match(readSpill.results[0].text, /12: Line 9:/);
}
assert.equal(launch('spill-outsider', [{ calls: [read(locator)] }, done]).results[0].error?.code, 'FS_SANDBOX_DENIED');

const cancelFile = local('cancel.txt', Buffer.alloc(32 * 1024 * 1024, 97));
const aborted = launch('cancelled', [{ calls: [read(cancelFile)] }, done], {
  flags: ['--allow-tool', 'read', '--cancel-after-ms', '100'], expect: 130, profileRead: 'dsh',
});
assert.ok(aborted.events.some(event => event.type === 'tool/call' && event.data.name === 'read'));
assert.equal(aborted.events.findLast(event => event.type === 'turn/end').data.reason.kind, 'aborted');
assert.ok(aborted.results.every(result => result.error));
renameSync(cancelFile, join(workspace, 'cancelled-handle-released.txt'));
const nativeCancelFile = local('cancel-native.txt', Buffer.alloc(64 * 1024 * 1024, 10));
const nativeAborted = launch('cancelled-native', [{ calls: [read(nativeCancelFile)] }, done], {
  flags: ['--allow-tool', 'read', '--cancel-after-ms', '100'], expect: 130, profileRead: 'rust',
});
assert.ok(nativeAborted.events.some(event => event.type === 'tool/call' && event.data.name === 'read'));
assert.equal(nativeAborted.events.findLast(event => event.type === 'turn/end').data.reason.kind, 'aborted');
assert.ok(nativeAborted.results.every(result => result.error));
renameSync(nativeCancelFile, join(workspace, 'native-handle-released.txt'));

let residentBenchmark;
let coldBenchmark;
if (trials) {
  const warmups = 2;
  const small = 'resident-small.txt';
  local(small, 'short read benchmarking line\r\n'.repeat(130));
  const probe = Array.from({ length: warmups + trials }, () =>
    [read(small, 7, 3), read('large.txt', 1_050_001, 2)]).flat();
  const direct = await original(probe, settings);
  const outcomes = {};
  for (const backend of ['rust', 'dsh']) {
    const outcome = launch('resident-' + backend, [{ calls: probe }, done], { profileRead: backend });
    assert.deepEqual(outcome.results, direct.results);
    outcomes[backend] = outcome.events.filter(event => event.type === 'tool/result').map(event => {
      const input = outcome.events[event.sourceEventSeqs[0]];
      assert.equal(input.type, 'tool/call');
      assert.equal(input.data.callId, event.data.message.toolCallId);
      return event.time - input.time;
    });
  }
  function samplesFor(series, index) {
    return series.filter((_, position) => position % 2 === index).slice(warmups);
  }
  function histogram(series) {
    assert.equal(series.length, trials);
    const sorted = series.toSorted((left, right) => left - right);
    return { samplesMs: series, p50: sorted[Math.ceil(trials * .5) - 1], p95: sorted[Math.ceil(trials * .95) - 1] };
  }
  const benchmarkStats = series => Object.fromEntries(['small', 'large'].map((name, index) =>
    [name, histogram(samplesFor(series, index))]));
  residentBenchmark = {
    warmups, trials, lengthBytes: [readFileSync(join(workspace, small)).length, readFileSync(large).length],
    scope: 'same files and offsets with prewarmed tool registrations; both CLI paths include session commits',
    cliClockResolutionMs: 1,
    directOriginal: benchmarkStats(direct.toolMs),
    native: benchmarkStats(outcomes.rust),
    bridgedOriginal: benchmarkStats(outcomes.dsh),
  };
  const cold = { rust: [], dsh: [] };
  for (let index = -warmups; index < trials; index++) {
    const order = index % 2 === 0 ? ['rust', 'dsh'] : ['dsh', 'rust'];
    const outputs = {};
    for (const backend of order) {
      outputs[backend] = launch('cold-' + backend + '-' + index, [{ calls: [probe[0]] }, done], { profileRead: backend });
      if (index >= 0) cold[backend].push(outputs[backend].elapsed);
    }
    assert.deepEqual(outputs.rust.results, outputs.dsh.results);
  }
  coldBenchmark = { trials, warmups, scope: 'process startup through exit, same profile and input, fresh session directory',
    native: histogram(cold.rust), bridgedOriginal: histogram(cold.dsh) };
}

const output = JSON.stringify({
  upstreamVersion: release, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch,
  cliSha256: createHash('sha256').update(readFileSync(exe)).digest('hex'),
  casesCompared: calls.length, sameTextErrorsAndMetadata: true, largeFileBytes: readFileSync(large).length,
  originalAndRustPersistenceReadback: true, junctionVerified, explicitDenyBeforeRead: true,
  noAccessToPathsOutsideWorkspace: true, bothSearchBackendsThenReadAndResume: true,
  languageHintsCompared: languageFiles.length, nativeWithoutNodeOrInstallation: true, sameProfileReadSwitch: true,
  disabledSharedDependencyRejected: true, optionalTimeoutPolicyHonored: true,
  owningSessionReadSpill: true, otherSessionDeniedSpill: true, cancelledFileHandleReleased: true,
  ...(residentBenchmark ? { residentBenchmark, coldBenchmark } : {}),
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
