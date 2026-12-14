import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const [installation, executable] = process.argv.slice(2);
assert.ok(installation && executable, 'pass the locked DSH installation and dshr.exe');
const install = resolve(installation);
const cli = resolve(executable);
const require = createRequire(resolve(install, 'package.json'));
const release = require('@deepseek-ai/dsh/package.json').version;
assert.ok(['0.2.2-rc.5', '0.3.0-rc.1'].includes(release));
assert.equal(require('@deepseek-ai/cordis/package.json').version, release === '0.3.0-rc.1' ? '4.2.0' : '4.1.0');

const host = spawn(cli, ['plugins', install], { stdio: ['pipe', 'pipe', 'inherit'], timeout: 45000 });
const done = once(host, 'close');
const output = createInterface({ input: host.stdout });
const replies = output[Symbol.asyncIterator]();
let id = 0;

async function command(operation, fields = {}, success = true) {
  const request = { id: ++id, operation, ...fields };
  host.stdin.write(`${JSON.stringify(request)}\n`);
  const reply = await replies.next();
  assert.equal(reply.done, false, `closed before ${operation}`);
  const result = JSON.parse(reply.value);
  assert.equal(result.id, request.id);
  assert.equal(result.ok, success, result.error);
  return success ? result.result : result.error;
}

function waiting(value) {
  assert.equal(value.titleState, 'pending');
  assert.equal(value.sessionTitlePublished, false);
  if (value.worker) {
    assert.equal(value.worker.titleActive, false);
    assert.equal(value.worker.hooks, 0);
  }
}

const dependency = (service, enabled = true) => command('set-dependency', { service, enabled });
function active(value, activations) {
  assert.equal(value.titleState, 'active');
  assert.equal(value.sessionTitlePublished, true);
  assert.equal(value.worker.titleActive, true);
  assert.equal(value.worker.hooks, 1);
  assert.equal(value.worker.activations, activations);
}

async function probe() {
  const result = await command('probe-title', { prompt: 'Local fallback from upstream title service' });
  assert.equal(result.value.title, 'Local fallback from upstream title');
  assert.equal(result.value.source.kind, 'fallback');
  assert.equal(result.hooks, 1);
  assert.equal(result.nextCalls, 1);
  assert.equal(result.sameStream, true);
  assert.equal(result.requiresLiveObject, true);
}

try {
  waiting(await command('mount-title'));
  waiting(await dependency('sessions'));
  waiting(await dependency('sessionProjections'));
  const initial = await command('connect');
  waiting(initial);
  assert.equal(initial.worker.activations, 0);
  assert.match(await command('probe-title', { prompt: 'pending' }, false), /unavailable/);
  active(await dependency('agents'), 1);
  await probe();
  active(await command('mount-title'), 1);

  waiting(await dependency('agents', false));
  assert.match(await command('probe-title', { prompt: 'revoked' }, false), /unavailable/);
  active(await dependency('agents'), 2);
  await probe();
  assert.equal((await command('mount-tools')).toolsPublished, true);
  assert.equal((await command('tool-schema')).name, 'todo_write');

  const old = await command('status');
  process.kill(old.workerPid);
  let crashed = await command('status');
  for (let attempt = 0; crashed.workerPid !== null && attempt < 20; attempt += 1) {
    await delay(20);
    crashed = await command('status');
  }
  waiting(crashed);
  assert.equal(crashed.workerPid, null);
  assert.equal(crashed.toolsPublished, false);
  assert.match(await command('probe-title', { prompt: 'offline' }, false), /unavailable/);
  const recovered = await command('connect');
  assert.notEqual(recovered.workerPid, old.workerPid);
  active(recovered, 1);
  assert.equal(recovered.toolsPublished, true);
  assert.deepEqual(recovered.worker.toolNames, ['todo_write']);
  await probe();
  const stopped = await command('unmount-title');
  assert.equal(stopped.titleState, 'unmounted');
  assert.equal(stopped.sessionTitlePublished, false);
  assert.equal(stopped.worker.hooks, 0);
  assert.equal(stopped.worker.titleActive, false);
  assert.equal(stopped.toolsPublished, true);
  assert.equal((await command('unmount-tools')).toolsPublished, false);
  host.stdin.end();
  assert.deepEqual(await done, [0, null]);
} finally {
  if (!host.stdin.destroyed) host.stdin.end();
  await done;
}

const scratch = await mkdtemp(join(tmpdir(), 'dshr-plugin-host-'));
const workspace = join(scratch, '项目');
const root = join(scratch, 'sessions');
const file = join(scratch, 'script.json');
await mkdir(workspace);
await writeFile(file, JSON.stringify([{ text: ['fixture'] }]));
const location = ['--workspace', workspace, '--data-dir', root, '--session', 'rename-试用'];
function launch(args) {
  const got = spawnSync(cli, args, { encoding: 'utf8', timeout: 20000 });
  assert.ifError(got.error);
  assert.equal(got.status, 0, got.stderr);
  return got.stdout.trim();
}
assert.equal(launch(['run', ...location, '--script', file, '--', 'native turn']), 'fixture');
const before = JSON.parse(launch(['history', ...location]));
const renamed = JSON.parse(launch(['title', '--dsh-install', install, ...location, '--rename', '  原版   标题 😀  ']));
assert.equal(renamed.title, '原版 标题 😀');
assert.equal(renamed.source.kind, 'user');
assert.deepEqual(JSON.parse(launch(['title', '--dsh-install', install, ...location])), renamed);
const after = JSON.parse(launch(['history', ...location]));
assert.equal(after.events.length, before.events.length + 1);
assert.deepEqual(after.events.slice(0, -1), before.events);
assert.equal(after.events.at(-1).seq, before.events.length);
assert.equal(after.events.at(-1).data.title, renamed.title);
const invalid = spawnSync(cli, ['title', '--dsh-install', install, ...location, '--rename', '   '],
  { encoding: 'utf8', timeout: 20000 });
assert.ifError(invalid.error);
assert.equal(invalid.status, 1);
assert.match(invalid.stderr, /title must contain visible characters/);
assert.deepEqual(JSON.parse(launch(['history', ...location])), after);

const refreshed = JSON.parse(launch(['title', '--dsh-install', install, ...location, '--persistence', 'dsh', '--refresh']));
assert.equal(refreshed.title, 'native turn');
assert.equal(refreshed.source.kind, 'fallback');
const afterRefresh = JSON.parse(launch(['history', ...location]));
assert.deepEqual(afterRefresh.events.slice(0, -1), after.events);
assert.equal(afterRefresh.events.length, after.events.length + 1);
const fallback = afterRefresh.events.at(-1);
assert.equal(fallback.seq, refreshed.eventSeq);
assert.equal(fallback.type, 'session/title');
assert.deepEqual(fallback.data.messageSeqs, [before.events.find(({ type }) => type === 'user/message').seq]);
assert.deepEqual(JSON.parse(launch(['title', '--dsh-install', install, ...location, '--refresh'])), refreshed);
assert.deepEqual(JSON.parse(launch(['history', ...location])), afterRefresh);

const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, persistence] = await Promise.all([
  load('cordis'), load('dsh-session'), load('dsh-session-persistence-jsonl'),
]);
const runtime = new Context();
try {
  await runtime.plugin(release === '0.3.0-rc.1' ? (await load('dsh-session-store')).default : SessionStore);
  await runtime.plugin(persistence, { root, compression: 'zstd' });
  const handle = await runtime.sessionPersistence.open(SessionId('rename-试用'), 'read');
  try { assert.deepEqual((await handle.read()).events, afterRefresh.events); } finally { await handle.close(); }
} finally { await runtime.fiber.dispose(); }

async function verifyWorkerRestartWithinTurn() {
  const restartModel = join(scratch, 'restart-model.json');
  const todos = status => [{ content: '保留已提交的清单', status }];
  const call = status => [{ name: 'todo_write', arguments: { todos: todos(status) } }];
  await writeFile(restartModel, JSON.stringify([
    { calls: call('in_progress') },
    { text: ['Next step'], delay_ms: 6000, calls: call('completed') },
    { text: ['Done'] },
  ]));
  const location = ['--workspace', workspace, '--data-dir', root, '--session', 'restart-during-turn'];
  const child = spawn(cli, ['run', ...location, '--dsh-install', install, '--script', restartModel,
    '--dsh-tools', '--allow-tool', 'todo_write', '--json', '--', 'Verify worker restart'], { stdio: ['ignore', 'pipe', 'inherit'], timeout: 35000 });
  const exit = once(child, 'close');
  function workerPid() {
    assert.ok(Number.isInteger(child.pid));
    const query = `Get-Process -Name node -ErrorAction SilentlyContinue | Where-Object { $_.Parent.Id -eq ${child.pid} } | Select-Object -ExpandProperty Id`;
    const result = spawnSync('pwsh.exe', ['-NoProfile', '-NonInteractive', '-Command', query], { encoding: 'utf8', timeout: 5000 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout.trim(), /^\d+$/);
    return Number(result.stdout.trim());
  }
  let originalPid;
  let completed = 0;
  try {
    for await (const line of createInterface({ input: child.stdout })) {
      const { event } = JSON.parse(line);
      if (event?.type !== 'tool/result') continue;
      assert.equal(event.data.message.isError, false);
      completed += 1;
      if (completed === 1) {
        originalPid = workerPid();
        process.kill(originalPid);
      }
    }
    assert.deepEqual(await exit, [0, null]);
    assert.equal(completed, 2);
    assert.ok(originalPid);
    const history = JSON.parse(launch(['history', ...location, '--dsh-install', install, '--persistence', 'dsh']));
    assert.deepEqual(history.events.filter(event => event.type === 'todo/write').map(event => event.data.todos),
      [todos('in_progress'), todos('completed')]);
  } finally {
    if (child.exitCode === null) child.kill();
    await exit;
  }
}

const workerRestartWithinTurn = process.platform === 'win32';
if (workerRestartWithinTurn) await verifyWorkerRestartWithinTurn();

console.log(JSON.stringify({ cordisRust: '0.6.1', cordisNode: require('@deepseek-ai/cordis/package.json').version, dsh: release,
  rustGatesActivation: true, withdrawalClearsRegistration: true, duplicateMountHasOneHook: true,
  workerCrashRevokesServices: true, workerReconnectRestartsOneGeneration: true,
  toolChainReconnectsWithTitle: true,
  originalFallbackAndSynchronousHook: true, originalRenamePersistsThroughRust: true,
  originalReaderSeesNativeCommit: true, invalidRenameDidNotAppend: true,
  liveCheckpointKeepsOriginalTitleReferences: true, liveCheckpointUsesProfileBackend: true,
  emptyCheckpointDidNotAppend: true,
  workerRestartWithinTurn,
}, null, 2));
