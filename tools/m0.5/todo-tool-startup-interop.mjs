import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [installed, before, after, report, count = '21'] = process.argv.slice(2);
const [installation, eager, deferred] = [installed, before, after].map(path => resolve(path));
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const workspace = mkdtempSync(join(parent, 'dshr-todo-startup-'));
const todo = { name: 'todo_write', arguments: { todos: [{ content: '  Verify startup  ', status: 'in_progress' }] } };
const text = { text: ['Startup fixture completed.'] };
function fixture(name, content) {
  const path = join(workspace, name);
  writeFileSync(path, JSON.stringify(content));
  return path;
}
const idle = fixture('idle.json', [text]);
const active = fixture('active.json', [{ calls: [todo] }, text]);
const single = fixture('single.yml', [{ id: 'tool-todo', config: { allowParallelInProgress: false } }]);
const custom = fixture('custom.yml', [{ id: 'system-prompt', config: { personaPrefix: 'Custom startup fixture.' } }]);
let nextId = 0;

function run(exe, called, { allowed = true, patch, noPath = false } = {}) {
  const id = String(++nextId);
  const profile = fixture(id + '.json', {
    dataDir: join(workspace, id), dshInstall: installation,
    dshProfile: { name: 'headless', home: join(workspace, 'upstream-home'), patches: patch ? [patch] : [] },
  });
  const env = { ...process.env, DSHR_BENCH_IPC: '1' };
  if (noPath) {
    for (const key of Object.keys(env)) {
      if (key.toLowerCase() === 'path') delete env[key];
    }
    env.Path = '';
  }
  const startedAt = Date.now();
  const start = performance.now();
  const child = spawnSync(exe, ['run', '--profile', profile, '--session', 'startup', '--workspace', workspace,
    '--script', called ? active : idle, '--dsh-tools', ...(allowed ? ['--allow-tool', 'todo_write'] : []),
    '--json', '--', 'Run the todo fixture.'], { encoding: 'utf8', env, timeout: 20000 });
  const elapsedMs = performance.now() - start;
  assert.ifError(child.error);
  assert.equal(child.status, 0, child.stderr);
  const events = child.stdout.trim().split('\n').map(line => JSON.parse(line).event).filter(Boolean);
  const call = events.find(event => event.type === 'tool/call');
  const result = events.find(event => event.type === 'tool/result');
  const resultData = result && { error: result.data.error, content: result.data.message.content };
  assert.equal(!!result, called);
  assert.equal(resultData?.error?.code, called && !allowed ? 'TOOL_DENIED' : undefined);
  const writes = events.filter(event => event.type === 'todo/write').map(event => event.data);
  assert.deepEqual(writes, called && allowed ? [{ todos: [{ content: 'Verify startup', status: 'in_progress' }] }] : []);
  return {
    sample: { elapsedMs, turnMs: events.find(event => event.type === 'turn/start').time - startedAt,
      toolMs: result && result.time - call.time,
      workers: child.stderr.split('\n').filter(line => line.startsWith('DSHR_NODE_IPC ')).length },
    result: { resultData, writes },
  };
}

function compare(first, second, workers) {
  assert.deepEqual(second.result, first.result);
  assert.equal(first.sample.workers, 1);
  assert.equal(second.sample.workers, workers);
}
compare(run(eager, true, { allowed: false }), run(deferred, true, { allowed: false, noPath: true }), 0);
compare(run(eager, true, { patch: single }), run(deferred, true, { patch: single }), 1);
compare(run(eager, false, { patch: single }), run(deferred, false, { patch: single, noPath: true }), 0);
compare(run(eager, false, { patch: custom }), run(deferred, false, { patch: custom }), 1);

function summarize(samples) {
  const metrics = Object.keys(samples[0]).filter(key => key !== 'workers' && samples[0][key] !== undefined);
  return { samples, ...Object.fromEntries(metrics.map(metric => {
    const values = samples.map(sample => sample[metric]).sort((a, b) => a - b);
    return [metric, { p50: values[Math.ceil(trials * .5) - 1], p95: values[Math.ceil(trials * .95) - 1] }];
  })) };
}
const warmups = 2;
const scenarios = {};
for (const called of [false, true]) {
  const rows = { eager: [], deferred: [] };
  for (let index = 0; index < warmups + trials; index++) {
    const binaries = index % 2 ? [deferred, eager] : [eager, deferred];
    const pair = new Map(binaries.map(exe => [exe, run(exe, called)]));
    compare(pair.get(eager), pair.get(deferred), Number(called));
    if (index >= warmups) {
      rows.eager.push(pair.get(eager).sample);
      rows.deferred.push(pair.get(deferred).sample);
    }
  }
  scenarios[called ? 'called' : 'unused'] = { eager: summarize(rows.eager), deferred: summarize(rows.deferred) };
}
const sha256 = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const evidence = {
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, trials, warmups,
  binaries: { eager: sha256(eager), deferred: sha256(deferred) }, scenarios,
  deniedBeforeNodeStarts: true, singleInProgressSchemaVerifiedOnActivation: true, customMountStillEager: true,
  resultsAndWritesEqual: true,
};
if (report) writeFileSync(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
else process.stdout.write(JSON.stringify(evidence, null, 2) + '\n');
