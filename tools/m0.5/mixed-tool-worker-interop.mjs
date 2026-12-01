import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

const [installed, wrapperArg, baseline, candidate, report, count = '21'] = process.argv.slice(2);
assert.ok(installed && wrapperArg && baseline && candidate, 'pass the DSH install, process-tree wrapper and CLI binaries');
const [installation, wrapper, control] = [installed, wrapperArg, baseline].map(path => resolve(path));
const shared = candidate !== '-' && resolve(candidate);
const sharedControl = process.env.DSHR_BENCH_SHARED_BASELINE === '1';
const controlName = sharedControl ? 'control' : 'separate';
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const root = mkdtempSync(join(parent, 'dshr-mixed-tool-workers-'));
const workspace = join(root, 'workspace');
mkdirSync(workspace);
const sample = join(workspace, 'sample.txt');
writeFileSync(sample, 'Start of the file.\nA known line.\nEnd of the file.\n');

const todos = status => [{ content: 'Read the file', status }];
const todo = status => ({ name: 'todo_write', arguments: { todos: todos(status) } });
const read = { name: 'read', arguments: { file_path: 'sample.txt', offset: 2, limit: 1 } };
const steps = {
  fileFirst: [read, todo('in_progress'), read, todo('completed')],
  todoFirst: [todo('in_progress'), read, todo('completed'), read],
};
for (const [order, calls] of Object.entries(steps)) {
  writeFileSync(join(root, order + '.json'), JSON.stringify([
    ...calls.map(call => ({ calls: [call] })), { text: ['Finished the task.'] },
  ]));
}

let next = 0;
function traces(stderr, tag) {
  const prefix = tag + ' ';
  return stderr.split('\n').filter(line => line.startsWith(prefix))
    .map(line => JSON.parse(line.slice(prefix.length)));
}

function command(model) {
  const data = join(root, 'sessions-' + ++next);
  const args = ['run', '--workspace', workspace, '--data-dir', data, '--session', 'mix',
    '--dsh-install', installation, '--read-backend', 'dsh', '--allow-tool', 'read',
    '--dsh-tools', '--allow-tool', 'todo_write', '--script', model, '--json', '--', 'Read and track the file.'];
  return { data, args };
}

function run(exe, order, expectedWorkers) {
  const { data, args } = command(join(root, order + '.json'));
  const start = performance.now();
  const proc = spawnSync(wrapper, [exe, ...args], {
    env: { ...process.env, DSHR_BENCH_IPC: '1' }, encoding: 'utf8', timeout: 20000,
  });
  const elapsedMs = performance.now() - start;
  assert.ifError(proc.error);
  assert.equal(proc.status, 0, proc.stderr);
  const [resources] = traces(proc.stderr, 'DSHR_PROCESS_TREE');
  assert.ok(resources, 'missing Windows process tree counters');
  const workers = traces(proc.stderr, 'DSHR_NODE_IPC');
  assert.equal(workers.length, expectedWorkers, proc.stderr);
  assert.ok(resources.processes >= expectedWorkers + 1);
  const events = proc.stdout.trim().split('\n').map(line => JSON.parse(line).event).filter(Boolean);
  const calls = events.filter(event => event.type === 'tool/call');
  const results = events.filter(event => event.type === 'tool/result');
  assert.deepEqual(calls.map(event => event.data.name), steps[order].map(call => call.name));
  assert.equal(results.length, 4);
  for (const [index, { data }] of results.entries()) {
    assert.equal(data.message.toolCallId, calls[index].data.callId);
    assert.equal(data.message.isError, false);
    if (calls[index].data.name === 'read') {
      assert.deepEqual(data.meta.lines, [{ number: 2, text: 'A known line.' }]);
    }
  }
  const writes = events.filter(event => event.type === 'todo/write');
  assert.deepEqual(writes.map(event => event.data.todos), [todos('in_progress'), todos('completed')]);
  const toolMs = calls.map((call, i) => results[i].time - call.time);
  return {
    sample: { elapsedMs, firstToolMs: toolMs[0], otherGroupFirstToolMs: toolMs[1],
      peakCommitMiB: resources.peakCommitBytes / 1024 ** 2,
      cpuMs: resources.userCpuMs + resources.kernelCpuMs,
      ipcFrames: workers.reduce((total, worker) => total + worker.sentFrames + worker.receivedFrames, 0),
      workers: workers.length, processes: resources.processes },
    behavior: results.map(({ data }) => ({ content: data.message.content, meta: data.meta })),
    events, data,
  };
}

function readBack(exe, runResult) {
  const history = spawnSync(exe, ['history', '--data-dir', runResult.data, '--session', 'mix',
    '--persistence', 'dsh', '--dsh-install', installation], { encoding: 'utf8', timeout: 20000 });
  assert.ifError(history.error);
  assert.equal(history.status, 0, history.stderr);
  assert.deepEqual(JSON.parse(history.stdout).events, runResult.events);
}

async function verifySharedRestart() {
  const model = join(root, 'restart.json');
  writeFileSync(model, JSON.stringify([
    ...steps.fileFirst.map((call, index) => ({
      calls: [call], ...(index === 2 && { text: ['Restart checkpoint.'], delay_ms: 6000 }),
    })),
    { text: ['Finished after restarting.'] },
  ]));
  const { data, args } = command(model);
  const child = spawn(shared, args, {
    env: { ...process.env, DSHR_BENCH_IPC: '1' }, stdio: ['ignore', 'pipe', 'pipe'], timeout: 30000,
  });
  const exit = once(child, 'close');
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const events = [];
  let completed = 0;
  try {
    for await (const line of createInterface({ input: child.stdout })) {
      const { event } = JSON.parse(line);
      if (!event) continue;
      events.push(event);
      if (event.type !== 'tool/result') continue;
      assert.equal(event.data.message.isError, false);
      if (++completed !== 2) continue;
      assert.ok(Number.isInteger(child.pid));
      const query = `Get-Process -Name node -ErrorAction SilentlyContinue | Where-Object { $_.Parent.Id -eq ${child.pid} } | Select-Object -ExpandProperty Id`;
      const processes = spawnSync('pwsh.exe', ['-NoProfile', '-NonInteractive', '-Command', query],
        { encoding: 'utf8', timeout: 5000 });
      assert.ifError(processes.error);
      assert.equal(processes.status, 0, processes.stderr);
      assert.match(processes.stdout.trim(), /^\d+$/);
      process.kill(Number(processes.stdout.trim()));
    }
    assert.deepEqual(await exit, [0, null], stderr);
    assert.equal(completed, 4);
    assert.equal(traces(stderr, 'DSHR_NODE_IPC').length, 2);
    const writes = events.filter(event => event.type === 'todo/write');
    assert.deepEqual(writes.map(event => event.data.todos), [todos('in_progress'), todos('completed')]);
    readBack(shared, { data, events });
  } finally {
    if (child.exitCode === null) child.kill();
    await exit;
  }
}

function summarize(samples) {
  const values = Object.keys(samples[0]).filter(key => key !== 'workers');
  return { samples, ...Object.fromEntries(values.map(key => {
    const sorted = samples.map(sample => sample[key]).sort((a, b) => a - b);
    return [key, { p50: sorted[Math.ceil(trials * .5) - 1], p95: sorted[Math.ceil(trials * .95) - 1] }];
  })) };
}

const warmups = 2;
const scenarios = {};
for (const order of Object.keys(steps)) {
  const samples = { control: [], shared: [] };
  let verified;
  for (let i = 0; i < warmups + trials; i++) {
    const launchControl = () => run(control, order, sharedControl ? 1 : 2);
    const launchShared = () => shared && run(shared, order, 1);
    let before;
    let after;
    if (i % 2) {
      after = launchShared();
      before = launchControl();
    } else {
      before = launchControl();
      after = launchShared();
    }
    if (after) assert.deepEqual(after.behavior, before.behavior);
    if (i < warmups) continue;
    samples.control.push(before.sample);
    if (after) samples.shared.push(after.sample);
    verified = after || before;
  }
  readBack(shared || control, verified);
  scenarios[order] = { [controlName]: summarize(samples.control), ...(shared && { shared: summarize(samples.shared) }) };
}
if (shared) await verifySharedRestart();

const sha256 = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const evidence = {
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, trials, warmups,
  binaries: { [controlName]: sha256(control), ...(shared && { shared: sha256(shared) }) },
  scope: 'same DSHR profile and original read/todo_write packages, fresh process and session each time',
  originalPersistenceReadback: true, bothToolOrdersChecked: true,
  ...(shared && { resultsAndMetadataEqual: true, bothGroupsRecoverAfterSharedWorkerExit: true }), scenarios,
};
const output = JSON.stringify(evidence, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
else process.stdout.write(output);
