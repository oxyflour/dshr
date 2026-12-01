import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, symlinkSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [installArg, exeArg = 'target/release/dshr.exe', report, count = '0', controlArg] = process.argv.slice(2);
assert.ok(installArg, 'pass the locked DSH installation');
const exe = resolve(exeArg);
const install = resolve(installArg);
const version = '0.2.2-rc.5';
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const backend = process.env.DSHR_MUTATION_BACKEND;
const controlBackend = process.env.DSHR_CONTROL_MUTATION_BACKEND;
assert.ok([backend, controlBackend].every(side => side === undefined || ['rust', 'dsh'].includes(side)));
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
assert.equal(require('@deepseek-ai/cordis/package.json').version, '4.1.0');
const load = name => {
  if (name !== 'cordis') assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
};

const fixtureRoot = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(fixtureRoot, { recursive: true });
const root = mkdtempSync(join(fixtureRoot, 'dshr-fs-mutation-'));
const mixed = join(root, 'rust-workspace');
const original = join(root, 'dsh-workspace');
function seed(file, contents) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, contents);
  return file;
}
const written = (file_path, content) => ({ name: 'write', arguments: { file_path, content } });
const edited = (file_path, old_string, new_string, replace_all) => ({ name: 'edit', arguments: { file_path, old_string, new_string, replace_all } });
const read = file_path => ({ name: 'read', arguments: { file_path } });
const priorText = 'original top\r\nunchanged one\r\nunchanged two\r\nunchanged three\r\nunchanged four\r\n' + '字'.repeat(1_520_000) + '😀\r\n';
const separated = ['old marker', ...Array.from({ length: 12 }, (_, index) => `context ${index}`), 'old marker'].join('\n') + '\n';
for (const workspace of [mixed, original]) {
  seed(join(workspace, 'existing.txt'), '\uFEFFfirst\r\nhere and here\r\nlast\r\n');
  seed(join(workspace, 'existing-dir', 'keep.txt'), 'leave directory unchanged');
  seed(join(workspace, 'binary.txt'), Buffer.from([1, 0, 2]));
  seed(join(workspace, 'binary-write.txt'), Buffer.from([3, 0, 4]));
  seed(join(workspace, 'big.txt'), priorText);
  seed(join(workspace, 'separated.txt'), separated);
  seed(join(workspace, 'repeated.txt'), 'begin\nrepeat\nleft\nrepeat\nright\nrepeat\nend\n');
  seed(join(workspace, 'eof.txt'), 'heading\nlast\n');
}
const calls = [
  written('nested\\new.txt', 'first line\r\nold line\r\n'),
  written('nested\\new.txt', 'first line\r\nnew line 中文😀\r\n'),
  edited('nested\\new.txt', 'new line', 'revamped'),
  read('nested\\new.txt'),
  written('empty.txt', ''),
  edited('existing.txt', 'here', 'there'),
  edited('existing.txt', 'here', 'there', true),
  edited('existing.txt', 'there and there\r\nlast', 'there again\nlast'),
  edited('existing.txt', 'does not occur', ''),
  edited('missing.txt', 'one', 'two'),
  written('existing-dir', 'should not overwrite a directory'),
  edited('binary.txt', 'one', 'two'),
  written('binary-write.txt', 'replaced as text'),
  written('  ', 'blank path must not resolve'),
  edited('existing.txt', '', 'invalid'),
  edited('existing.txt', 'one', 'one'),
  edited('big.txt', 'original top', 'updated top'),
  edited('separated.txt', 'old marker', 'new marker', true),
  written('repeated.txt', 'begin\nrepeat\nright\nrepeat\nleft\nrepeat\nend\n'),
  written('eof.txt', 'heading\nlast'),
  written('eof.txt', 'heading\nlast\n'),
  { name: 'write', arguments: { file_path: false } },
  { name: 'edit', arguments: { old_string: 3, new_string: null, replace_all: 'false' } },
  { name: 'write', arguments: [] },
  { name: 'write', arguments: { file_path: 'optional.txt', content: 'ok', extra: true } },
];
const args = ['--allow-tool', 'read', '--allow-tool', 'write', '--allow-tool', 'edit'];

function result(text, error, meta) {
  return { text, error: error ? { name: error.name, code: error.code } : null, meta: meta ?? null };
}

const { Context } = await load('cordis');
async function runOriginal(workspace, inputs) {
  const context = new Context();
  try {
    context.provide('workingDirectory', { ensure: () => workspace });
    for (const [name, config] of [
      ['dsh-fs-local', { cwd: workspace }], ['dsh-system-prompt', { personaPrefix: '' }],
      ['dsh-tools'], ['dsh-tool-executor-native'],
      ['dsh-tool-fs', { read: true, readImage: false, write: true, edit: true, applyPatch: false }],
    ]) {
      const plugin = await load(name);
      await context.plugin(plugin.default ?? plugin, config);
    }
    const outputs = [];
    const timings = [];
    for (const [index, call] of inputs.entries()) {
      const at = performance.now();
      const { results: [settled] } = await context.tools.execute({
        agent: { id: 'fixture', session: { header: { id: 'fixture' } } }, signal: new AbortController().signal,
        calls: [{ type: 'tool-call', id: String(index), name: call.name, arguments: JSON.stringify(call.arguments) }],
      });
      timings.push(performance.now() - at);
      outputs.push(result(settled.result.content.map(block => block.text).join('\n'), settled.result.error?.info, settled.result.meta));
    }
    return { outputs, timings };
  } finally {
    await context.fiber.dispose();
  }
}

function launch(
  id, workspace, inputs, { grants = args, dataRoot, patches = [], expect = 0, cancel, steps, measure = false,
    executable = exe, mutationBackend = backend } = {},
) {
  const dir = join(root, id);
  const model = seed(join(dir, 'model.json'), JSON.stringify(steps ?? [{ calls: inputs }, { text: ['Fixture passed.'] }]));
  const patch = seed(join(dir, 'patch.yml'), JSON.stringify(patches));
  const profile = seed(join(dir, 'profile.json'), JSON.stringify({
    dataDir: dataRoot ?? 'sessions', dshInstall: install,
    dshProfile: { name: 'headless', home: join(root, 'dsh-home'), patches: [patch] },
  }));
  const flags = ['--session', id, '--workspace', workspace, '--profile', profile];
  const started = performance.now();
  const child = spawnSync(executable, ['run', ...flags, ...grants,
    ...(mutationBackend ? ['--mutation-backend', mutationBackend] : []),
    ...(cancel ? ['--cancel-after-ms', String(cancel)] : []), '--script', model, '--json', '--', 'Use the synthetic fixture.'],
  { encoding: 'utf8', timeout: 45_000, maxBuffer: 64 * 1024 * 1024,
    env: measure ? { ...process.env, DSHR_BENCH_IPC: '1', DSHR_BENCH_FS_STARTUP: '1' } : process.env });
  const elapsedMs = performance.now() - started;
  assert.ifError(child.error);
  assert.equal(child.status, expect, child.stderr + '\n' + child.stdout.slice(-2_000));
  const events = child.stdout.trim().split('\n').filter(Boolean).map(line => JSON.parse(line).event).filter(Boolean);
  const outputs = events.filter(event => event.type === 'tool/result').map(({ data }) =>
    result(data.message.content[0].text, data.error, data.meta));
  return { outputs, events, flags, elapsedMs, stderr: child.stderr };
}

function scrub(value, workspace) {
  return JSON.parse(JSON.stringify(value, (_, entry) => typeof entry === 'string' ? entry.replaceAll(workspace, '<workspace>') : entry));
}
const stock = await runOriginal(original, calls);
const own = launch('comparison', mixed, calls);
assert.equal(own.outputs.length, stock.outputs.length);
for (const [idx, input] of calls.entries()) {
  assert.deepEqual(scrub(own.outputs[idx], mixed), scrub(stock.outputs[idx], original), JSON.stringify(input).slice(0, 160));
}
const files = ['nested\\new.txt', 'empty.txt', 'existing.txt', 'binary.txt', 'binary-write.txt', 'big.txt',
  'existing-dir\\keep.txt', 'separated.txt', 'repeated.txt', 'eof.txt', 'optional.txt'];
for (const file of files) {
  assert.deepEqual(readFileSync(join(mixed, file)), readFileSync(join(original, file)), file);
}
const separatedDiffs = own.outputs[calls.findIndex(call => call.arguments.file_path === 'separated.txt')].meta.diffs;
assert.equal(separatedDiffs.length, 2);
assert.ok(separatedDiffs.every(diff => diff.oldText.includes('old marker') && diff.newText.includes('new marker')));
for (const [index, call] of calls.entries()) {
  if (call.arguments.file_path === 'eof.txt') assert.equal(own.outputs[index].meta.diffs.length, 1);
}
assert.ok(readFileSync(join(mixed, 'existing.txt'), 'utf8').includes('there again\r\nlast\r\n'));
assert.equal(existsSync(join(mixed, 'missing.txt')), false);
const replay = spawnSync(exe, ['history', ...own.flags, '--persistence', 'dsh'], { encoding: 'utf8', timeout: 30_000 });
assert.ifError(replay.error);
assert.equal(replay.status, 0, replay.stderr);
const persisted = JSON.parse(replay.stdout).events;
// CLI permission setup commits before the Agent attaches its notification receiver.
assert.deepEqual(persisted.slice(0, 3).map(({ seq, type, data }) => ({ seq, type, data })), [
  { seq: 0, type: 'permission/preset', data: { preset: 'workspace-write' } },
  { seq: 1, type: 'sandbox/mode', data: { mode: 'workspace-write' } },
  { seq: 2, type: 'approval/policy', data: { policy: 'ask' } },
]);
assert.deepEqual(persisted.slice(3), own.events);

let differentialCases = 0;
let switchedOnSameHistory = false;
if (backend === 'rust') {
  let state = 1;
  const next = (limit) => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return (state >>> 8) % limit;
  };
  const lines = ['same', 'other', '', '中文😀', '    '];
  const text = () => Array.from({ length: next(24) }, () => lines[next(lines.length)]).join('\n') + (next(2) ? '\n' : '');
  const matrix = Array.from({ length: 128 }, (_, index) => {
    const name = `alignment-${index}.txt`;
    const before = text();
    seed(join(mixed, name), before);
    seed(join(original, name), before);
    return written(name, text());
  });
  const expected = await runOriginal(original, matrix);
  const actual = launch('line-alignment', mixed, matrix);
  for (const [index, call] of matrix.entries()) {
    const name = call.arguments.file_path;
    assert.deepEqual(scrub(actual.outputs[index], mixed), scrub(expected.outputs[index], original), name);
    assert.deepEqual(readFileSync(join(mixed, name)), readFileSync(join(original, name)), name);
  }
  differentialCases = matrix.length;

  const file = 'mutation-switch.txt';
  const switches = [
    ['rust', written(file, 'Step one.\n')],
    ['dsh', edited(file, 'one', 'two')],
    ['rust', edited(file, 'two', 'three')],
  ];
  for (const [mutationBackend, input] of switches) {
    const turn = launch('mutation-switch', mixed, [input], { mutationBackend });
    assert.equal(turn.outputs[0].error, null);
  }
  const flags = ['--profile', join(root, 'mutation-switch', 'profile.json'), '--session', 'mutation-switch'];
  const snapshots = [[], ['--persistence', 'dsh']].map(persistence => {
    const child = spawnSync(exe, ['history', ...flags, ...persistence], { encoding: 'utf8', timeout: 30000 });
    assert.ifError(child.error);
    assert.equal(child.status, 0, child.stderr);
    return JSON.parse(child.stdout).events;
  });
  assert.deepEqual(snapshots[0], snapshots[1]);
  assert.equal(snapshots[0].filter(event => event.type === 'tool/result').length, switches.length);
  assert.equal(readFileSync(join(mixed, file), 'utf8'), 'Step three.\n');
  switchedOnSameHistory = true;
}

const outside = seed(join(root, 'outside', 'sentinel.txt'), 'outside sentinel');
let junctionVerified = false;
try {
  symlinkSync(dirname(outside), join(mixed, 'junction'), 'junction');
  junctionVerified = true;
} catch (error) {
  if (!['EPERM', 'EACCES'].includes(error.code) || process.env.DSHR_REQUIRE_TEST_JUNCTION === '1') throw error;
}
const blocked = [
  written(outside, 'must not escape'), written('../outside/sentinel.txt', 'must not escape'),
  edited('../outside/sentinel.txt', 'outside', 'changed'), written('existing.txt:secret', 'cannot open stream'),
  written('NUL.txt', 'cannot open device'), written('.dshr-mutation-lock', 'cannot replace lock'),
  ...(junctionVerified ? [written('junction\\new.txt', 'cannot create through a junction'), edited('junction\\sentinel.txt', 'outside', 'changed')] : []),
];
const refused = launch('boundary', mixed, blocked);
assert.ok(refused.outputs.every(output => output.error?.code === 'FS_SANDBOX_DENIED'), JSON.stringify(refused.outputs));
assert.equal(readFileSync(outside, 'utf8'), 'outside sentinel');
assert.equal(existsSync(join(dirname(outside), 'new.txt')), false);
const ungranted = launch('denied', mixed, [written('denied.txt', 'cannot write')], { grants: ['--fs-write'] });
assert.equal(ungranted.outputs[0].error?.code, 'TOOL_DENIED');
assert.equal(existsSync(join(mixed, 'denied.txt')), false);
seed(join(mixed, 'guarded.txt'), 'guarded original');
const guarded = launch('guarded-policy', mixed, [written('guarded.txt', 'cannot write')], {
  grants: ['--allow-tool', 'write'], patches: [{ id: 'fs-observation-policy', disabled: false }],
});
assert.equal(guarded.outputs[0].error?.code, 'FS_NOT_OBSERVED');
assert.equal(readFileSync(join(mixed, 'guarded.txt'), 'utf8'), 'guarded original');
let customDependenciesUseOriginal = false;
if (backend === 'rust') {
  const patches = [{ id: 'system-prompt', config: { personaPrefix: 'Custom system configuration.' } }];
  const custom = launch('custom-uses-original', mixed, [written('custom.txt', 'original worker')], {
    patches, measure: true, mutationBackend: null,
  });
  assert.equal(custom.outputs[0].error, null);
  assert.equal(trace(custom.stderr, 'DSHR_NODE_IPC').length, 1);
  const forced = launch('custom-forces-native', mixed, [written('custom-forced.txt', 'must not write')], { patches, expect: 1 });
  assert.match(forced.stderr, /custom tool-fs dependencies require --mutation-backend dsh/);
  assert.equal(existsSync(join(mixed, 'custom-forced.txt')), false);
  customDependenciesUseOriginal = true;
}
const internal = join(mixed, 'this-session');
const rejectStore = launch('protect-data', mixed, [written('this-session\\untouched.txt', 'cannot alter session data')], { dataRoot: internal });
assert.equal(rejectStore.outputs[0].error?.code, 'FS_SANDBOX_DENIED');
assert.equal(existsSync(join(internal, 'untouched.txt')), false);

const cancelTarget = join(mixed, 'cancelled.txt');
const cancelled = launch('cancel', mixed, [], {
  cancel: 100, expect: 130, grants: ['--allow-tool', 'write'],
  steps: [{ text: ['Waiting for cancellation.'], delay_ms: 1000, calls: [written('cancelled.txt', 'must not be published')] }],
});
assert.equal(cancelled.events.findLast(event => event.type === 'turn/end').data.reason.kind, 'aborted');
assert.ok(cancelled.outputs.every(output => output.error));
assert.equal(existsSync(cancelTarget), false);
const largeCancelled = launch('cancel-large', mixed, [written('cancelled.txt', 'a'.repeat(12 * 1024 * 1024))], {
  cancel: 100, expect: 130, grants: ['--allow-tool', 'write'],
});
assert.equal(largeCancelled.events.findLast(event => event.type === 'turn/end').data.reason.kind, 'aborted');
assert.equal(existsSync(cancelTarget), false);
for (const directory of [mixed, join(mixed, 'nested')]) {
  assert.ok(readdirSync(directory).every(name => !name.startsWith('.dshr-mutation-')));
}

function toolIntervals({ events }) {
  return events.filter(event => event.type === 'tool/result').map(event => {
    const call = events[event.sourceEventSeqs[0]];
    assert.equal(call.type, 'tool/call');
    return event.time - call.time;
  });
}

function summarize(samples) {
  const sorted = samples.toSorted((a, b) => a - b);
  return { samples, p50Ms: sorted[Math.ceil(samples.length * .50) - 1], p95Ms: sorted[Math.ceil(samples.length * .95) - 1] };
}

function trace(stderr, label) {
  return stderr.split('\n').filter(line => line.startsWith(label + ' '))
    .map(line => JSON.parse(line.slice(label.length + 1)));
}

function summarizeStartup(samples) {
  return Object.fromEntries(Object.entries(samples).map(([tool, rows]) => [tool, {
    samples: rows,
    ...Object.fromEntries(['firstCallMs', 'secondCallMs', 'elapsedMs'].map(key => {
      const { p50Ms, p95Ms } = summarize(rows.map(row => row[key]));
      return [key, { p50Ms, p95Ms }];
    })),
  }]));
}

let resident;
let firstAndSecondUse;
if (trials > 0) {
  const warmups = 2;
  const workload = Array.from({ length: warmups + trials }, (_, index) =>
    written('resident.txt', 'line one\nchanging line ' + index + '\n'));
  const upstream = await runOriginal(original, workload);
  const measured = launch('resident', mixed, workload);
  assert.deepEqual(scrub(measured.outputs, mixed), scrub(upstream.outputs, original));
  resident = {
    trials, warmups, scope: 'resident text overwrite; Rust CLI interval includes IPC and event commit',
    mixed: summarize(toolIntervals(measured).slice(warmups)), originalLocalProvider: summarize(upstream.timings.slice(warmups)),
  };

  const file = 'startup.txt';
  const initial = 'Heading.\nBefore.\n';
  const changes = {
    write: [written(file, 'Heading.\nFirst.\n'), written(file, 'Heading.\nSecond.\n')],
    edit: [edited(file, 'Before.', 'First.'), edited(file, 'First.', 'Second.')],
  };
  const expected = {};
  const experiment = [{ name: 'candidate', executable: exe, mutationBackend: backend, samples: { write: [], edit: [] } }];
  if (controlArg || controlBackend) experiment.push({ name: 'control', executable: controlArg ? resolve(controlArg) : exe,
    mutationBackend: controlBackend, samples: { write: [], edit: [] } });
  for (const [tool, inputs] of Object.entries(changes)) {
    seed(join(original, file), initial);
    const reference = await runOriginal(original, inputs);
    expected[tool] = scrub(reference.outputs, original);
    assert.ok(reference.outputs.every(output => output.error === null));
    assert.equal(readFileSync(join(original, file), 'utf8'), 'Heading.\nSecond.\n');
  }
  function sample(tool, index, { name, executable, mutationBackend }) {
    seed(join(mixed, file), initial);
    const inputs = changes[tool];
    const run = launch(`cold-${name}-${tool}-${index}`, mixed, inputs, {
      grants: ['--allow-tool', tool], measure: true, executable, mutationBackend,
      steps: inputs.map(call => ({ calls: [call] })).concat({ text: ['Fixture passed.'] }),
    });
    assert.deepEqual(scrub(run.outputs, mixed), expected[tool]);
    assert.equal(readFileSync(join(mixed, file), 'utf8'), 'Heading.\nSecond.\n');
    const workers = trace(run.stderr, 'DSHR_NODE_IPC');
    assert.equal(workers.length, mutationBackend === 'rust' ? 0 : 1);
    assert.ok(workers.every(worker => worker.sentFrames > 0 && worker.receivedFrames > 0));
    const intervals = toolIntervals(run);
    assert.equal(intervals.length, 2);
    const [firstCallMs, secondCallMs] = intervals;
    const host = trace(run.stderr, 'DSHR_FS_STARTUP');
    const js = trace(run.stderr, 'DSHR_FS_JS_STARTUP');
    assert.equal(host.length, js.length);
    assert.ok(host.length <= 1);
    return { firstCallMs, secondCallMs, elapsedMs: run.elapsedMs, workers: workers.length, ipc: workers[0],
      ...(host.length && { startup: { ...host[0], node: js[0] } }),
    };
  }
  for (let index = 0; index < warmups + trials; index++) {
    const order = index % 2 === 0 ? ['write', 'edit'] : ['edit', 'write'];
    const builds = index % 2 === 0 ? experiment : experiment.toReversed();
    for (const tool of order) {
      for (const variant of builds) {
        const row = sample(tool, index, variant);
        if (index >= warmups) variant.samples[tool].push(row);
      }
    }
  }
  const [candidate, control] = experiment;
  firstAndSecondUse = {
    trials, warmups, originalOutputsAndFinalFileVerified: true, backend: candidate.mutationBackend,
    scope: 'fresh CLI with two authorized mutations in separate model steps; original first call includes Node activation',
    modes: summarizeStartup(candidate.samples),
    ...(control && { control: { cliSha256: createHash('sha256').update(readFileSync(control.executable)).digest('hex'),
      backend: control.mutationBackend, modes: summarizeStartup(control.samples),
    } }),
  };
}

const output = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, checkedCalls: calls.length,
  cliSha256: createHash('sha256').update(readFileSync(exe)).digest('hex'),
  backend, differentialCases, switchedOnSameHistory, customDependenciesUseOriginal,
  matchingTextErrorsAndDiffs: true, resultingFilesByteEqual: files.length, largeMutationBasisBytes: Buffer.byteLength(priorText) * 2,
  originalPersistenceReadback: true, junctionVerified, grantsChecked: true, workingDirectoryBoundary: true,
  repeatedLinesSplitHunksAndEofVerified: true,
  rejectsActiveDataDirectory: true, observationPolicyCannotBeSilentlyBypassed: true,
  cancellationBeforeToolDispatch: true, largeRequestCancelledWithoutPublication: true,
  stagingArtifactsClean: true, ...(resident ? { resident, firstAndSecondUse } : {}),
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
