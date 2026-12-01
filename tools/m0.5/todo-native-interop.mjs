import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [installed, executable, report] = process.argv.slice(2);
const [installation, cli] = [installed, executable].map(path => resolve(path));
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const root = mkdtempSync(join(parent, 'dshr-todo-native-'));
const workspace = join(root, 'workspace');
mkdirSync(workspace);
const data = join(root, 'data');

const env = { ...process.env, DSHR_BENCH_IPC: '1' };
const noPath = Object.fromEntries(Object.entries(env).filter(([key]) => key.toLowerCase() !== 'path'));
noPath.Path = '';
const pending = { content: 'List task', status: 'pending' };
const active = { content: 'Task in progress', status: 'in_progress' };
const scenarios = [
  { todos: [] },
  { todos: [pending, active, { content: 'Done', status: 'completed' }], ignored: true },
  { todos: [{ content: '\uFEFF\u00a0中文 😀\u2028', status: 'pending' }, { content: '\u0085', status: 'pending' },
    { content: 'First paragraph\u2029Second paragraph', status: 'pending' }] },
  { todos: [active, { ...active, content: 'Other active' }] },
  { todos: Array.from({ length: 1000 }, (_, index) => ({ content: 'Item ' + index, status: 'pending' })) },
  null, [], 'not an object', {}, { todos: null }, { todos: 4 },
  { todos: [null] }, { todos: [[]] }, { todos: [{}] },
  { todos: [{ status: 'pending' }] }, { todos: [{ content: 'x' }] },
  { todos: [{ content: false, status: 'invalid' }] },
  { todos: [{ content: 'x', status: null }, {}, false] },
  { todos: [{ ...pending, 10: true, 2: true, more: 'extra' }] },
  { todos: [JSON.parse('{"content":"x","status":"pending","__proto__":1}')] },
  { todos: [{ content: '\u3000\t\n\uFEFF', status: 'pending' }] },
  { todos: [pending, { content: ' ' + pending.content + ' ', status: 'completed' }] },
  { todos: [{ content: 'Quotes " and backslashes \\', status: 'pending' },
    { content: ' Quotes " and backslashes \\ ', status: 'completed' }] },
];

function fixture(name, content) {
  const file = join(root, name);
  writeFileSync(file, JSON.stringify(content));
  return file;
}
const single = fixture('single.patch.yml', [
  { id: 'tool-todo', config: { allowParallelInProgress: false } },
  { id: 'session-persistence-jsonl', config: { compression: 'none' } },
]);
const custom = fixture('custom.patch.yml', [
  { id: 'system-prompt', config: { personaPrefix: 'Custom configuration fixture.' } },
]);
const profile = (name, patch, backend) => fixture(name + '.json', {
  dataDir: data, dshInstall: installation,
  dshProfile: { name: 'headless', home: join(root, 'dsh-home'), patches: [patch] },
  ...(backend && { plugins: { 'tool-todo': backend } }),
});
const singleProfile = profile('single', single, 'dsh');
const customProfile = profile('custom', custom);

function command(args, { environment = env, exitCode = 0 } = {}) {
  const child = spawnSync(cli, args, { env: environment, encoding: 'utf8', timeout: 30000,
    maxBuffer: 16 * 1024 * 1024 });
  assert.ifError(child.error);
  assert.equal(child.status, exitCode, child.stderr);
  return child;
}
const call = arguments_ => ({ name: 'todo_write', arguments: arguments_ });
function run(id, values, { flags = [], environment = env, grant = true, cancellation = false } = {}) {
  const model = fixture(id + '.json', [
    { calls: values.map(call), ...(cancellation && { text: ['Before tool.'], delay_ms: 1500 }) },
    { text: ['Finished.'] },
  ]);
  const child = command(['run', '--data-dir', data, '--session', id, '--workspace', workspace,
    '--script', model, '--json', ...flags, ...(grant ? ['--allow-tool', 'todo_write'] : []),
    ...(cancellation ? ['--cancel-after-ms', '500'] : []), '--', 'Verify todo parity.'],
  { environment, exitCode: cancellation ? 130 : 0 });
  const events = child.stdout.trim().split('\n').flatMap(line => {
    const { type, event } = JSON.parse(line);
    return type === 'committed' ? [event] : [];
  });
  const calls = events.filter(event => event.type === 'tool/call');
  const writes = events.filter(event => event.type === 'todo/write');
  const results = events.filter(event => event.type === 'tool/result');
  for (const [index, result] of results.entries()) {
    const owner = calls[index];
    assert.deepEqual(result.sourceEventSeqs, [owner.seq]);
    assert.equal(result.data.message.toolCallId, owner.data.callId);
    assert.equal(result.seq - owner.seq, result.data.message.isError ? 1 : 2);
  }
  return {
    events, calls, writes, results,
    comparable: { writes: writes.map(event => event.data), results: results.map(({ data }) => ({
      content: data.message.content, isError: data.message.isError, error: data.error, meta: data.meta,
    })) },
    workers: child.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length,
  };
}
const original = ['--dsh-install', installation, '--todo-backend', 'dsh'];
const parallelRust = run('parallel-rust', scenarios, { environment: noPath });
const parallelDsh = run('parallel-dsh', scenarios, { flags: original });
const singleRust = run('single-rust', scenarios, { flags: ['--profile', singleProfile, '--todo-backend', 'rust'],
  environment: noPath });
const singleDsh = run('single-dsh', scenarios, { flags: ['--profile', singleProfile] });
for (const [native, upstream] of [[parallelRust, parallelDsh], [singleRust, singleDsh]]) {
  assert.equal(native.results.length, scenarios.length);
  assert.equal(native.workers, 0);
  assert.equal(upstream.workers, 1);
  assert.deepEqual(native.comparable, upstream.comparable);
}
assert.equal(parallelRust.writes.length, 5);
assert.equal(singleRust.writes.length, 4);
assert.match(singleRust.comparable.results[3].content[0].text, /at most one task may be in_progress/);
assert.equal(run('custom-dsh', [{ todos: [] }], { flags: ['--profile', customProfile] }).workers, 1);
const forcedNative = command(['run', '--session', 'custom-native', '--workspace', workspace,
  '--profile', customProfile, '--script', join(root, 'custom-dsh.json'), '--todo-backend', 'rust',
  '--allow-tool', 'todo_write', '--', 'Verify custom dependency handling.'], { exitCode: 1 });
assert.match(forcedNative.stderr, /custom tool-todo dependencies require --todo-backend dsh/);

const denied = run('denied', [{ todos: [pending] }], { flags: ['--dsh-tools', '--todo-backend', 'rust'],
  environment: noPath, grant: false });
assert.equal(denied.comparable.results[0].error.code, 'TOOL_DENIED');
assert.equal(denied.writes.length, 0);
assert.equal(denied.workers, 0);
const cancelled = run('cancelled', [{ todos: [pending] }], { environment: noPath, cancellation: true });
assert.equal(cancelled.calls.length, 0);
assert.equal(cancelled.writes.length, 0);
assert.equal(cancelled.workers, 0);

function read(id, dsh) {
  const flags = dsh ? ['--dsh-install', installation, '--persistence', 'dsh'] : [];
  return JSON.parse(command(['history', '--data-dir', data, '--session', id, ...flags]).stdout);
}
for (const [id, expected] of [['parallel-rust', parallelRust], ['single-rust', singleRust]]) {
  assert.deepEqual(read(id, true).events, expected.events);
}
const switched = run('parallel-rust', [{ todos: [active] }], { flags: [...original, '--persistence', 'dsh'] });
assert.deepEqual(read('parallel-rust', true).events, [...parallelRust.events, ...switched.events]);
const back = run('parallel-rust', [{ todos: [] }], { environment: noPath });
assert.deepEqual(read('parallel-rust', true).events, [...parallelRust.events, ...switched.events, ...back.events]);
assert.equal(back.writes.length, 1);

const body = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch,
  cliSha256: createHash('sha256').update(readFileSync(cli)).digest('hex'),
  matchingInputsAndResultsPerPolicy: scenarios.length, modelResultTextErrorsAndEventsEqual: true,
  standardDefaultWithoutNodeOrInstallation: true, customProfileUsesOriginalWorker: true,
  explicitNativeRejectsCustomDependencies: true,
  unicodeSeparatorsCrossOriginalIpcInOneFrame: true,
  deniedAndCancelledDoNotWrite: true, originalReadsJsonlAndZstandard: true,
  rustDshRustSameSessionVerified: true,
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), body);
else process.stdout.write(body);
