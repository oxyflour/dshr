import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [installArg, beforeArg, afterArg, report, sampleCount = '21'] = process.argv.slice(2);
assert.ok(installArg && beforeArg && afterArg, 'pass the locked installation and both CLI binaries');
const installation = resolve(installArg);
const binaries = { before: resolve(beforeArg), after: resolve(afterArg) };
const require = createRequire(join(installation, 'package.json'));
const locked = require('@deepseek-ai/dsh/package.json').version;
assert.equal(locked, '0.2.2-rc.5');
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const root = mkdtempSync(join(parent, 'dshr-file-startup-'));
const workspace = join(root, 'workspace');
mkdirSync(workspace);
writeFileSync(join(workspace, 'input.txt'), 'Heading.\nneedle on line 2\nFinal line.\n');
const fixture = (name, value) => {
  const path = join(root, name);
  writeFileSync(path, JSON.stringify(value));
  return path;
};
const call = (name, args) => ({ name, arguments: args });
const textual = { text: ['Startup fixture completed.'] };
const definitions = [
  call('glob', { pattern: 'input.*' }),
  call('grep', { pattern: 'needle', path: 'input.txt' }),
  call('read', { file_path: 'input.txt', offset: 2, limit: 1 }),
  call('write', { file_path: 'output.txt', content: 'Written by the test.\n' }),
  call('edit', { file_path: 'output.txt', old_string: 'test', new_string: 'fixture' }),
];
const model = {
  unused: fixture('unused.json', [textual]),
  denied: fixture('denied.json', [{ calls: definitions }, textual]),
  used: fixture('used.json', [{ calls: definitions }, textual]),
};
const selected = ['--fs-search', '--fs-read', '--fs-write', '--fs-edit'];
const granted = ['glob', 'grep', 'read', 'write', 'edit'].flatMap(tool => ['--allow-tool', tool]);
let launches = 0;
function launch(side, scenario, { patch, grant = scenario !== 'denied' } = {}) {
  writeFileSync(join(workspace, 'output.txt'), 'Before.\n');
  const id = String(++launches);
  const profile = fixture(id + '.json', {
    dataDir: join(root, id), dshInstall: installation,
    dshProfile: { name: 'headless', home: join(root, 'upstream-home'), patches: patch ? [patch] : [] },
  });
  const time = Date.now();
  const start = performance.now();
  const child = spawnSync(binaries[side], ['run', '--profile', profile,
    '--session', 'startup', '--workspace', workspace, '--script', model[scenario],
    '--search-backend', 'dsh', '--read-backend', 'dsh', ...selected,
    ...(grant ? granted : []), '--json', '--', 'Run the startup fixture.'], {
    encoding: 'utf8', env: { ...process.env, DSHR_BENCH_IPC: '1' }, timeout: 20000,
  });
  const elapsedMs = performance.now() - start;
  assert.ifError(child.error);
  assert.equal(child.status, 0, child.stderr + '\n' + child.stdout.slice(-1500));
  const events = child.stdout.trim().split('\n').map(line => JSON.parse(line).event).filter(Boolean);
  const results = events.filter(event => event.type === 'tool/result').map(({ data }) => ({
    content: data.message.content, meta: data.meta, error: data.error,
  }));
  const workers = child.stderr.split('\n').filter(line => line.startsWith('DSHR_NODE_IPC '))
    .map(line => JSON.parse(line.slice('DSHR_NODE_IPC '.length)));
  const startedMs = events.find(event => event.type === 'turn/start').time - time;
  const firstCall = events.find(event => event.type === 'tool/call');
  const firstResult = events.find(event => event.type === 'tool/result');
  return {
    elapsedMs, startedMs, firstToolMs: firstCall ? firstResult.time - firstCall.time : undefined,
    workers, results, finalFile: readFileSync(join(workspace, 'output.txt'), 'utf8'),
  };
}
function check(scenario, before, after, afterWorkers) {
  assert.equal(before.workers.length, 1);
  assert.equal(after.workers.length, afterWorkers);
  assert.deepEqual(before.results, after.results);
  assert.equal(before.finalFile, after.finalFile);
  if (scenario === 'used') {
    assert.equal(after.results.length, 5);
    assert.ok(after.results.every(entry => !entry.error));
    assert.equal(after.finalFile, 'Written by the fixture.\n');
  } else {
    const expected = scenario === 'denied' ? 5 : 0;
    assert.equal(after.results.length, expected);
    assert.ok(after.results.every(entry => entry.error?.code === 'TOOL_DENIED'));
    assert.equal(after.finalFile, 'Before.\n');
  }
}
check('denied', launch('before', 'denied'), launch('after', 'denied'), 0);
const limits = fixture('custom-limits.yml', [
  { id: 'tool-fs-search', config: { globMaxResults: 11, grepMaxMatches: 31, sampleOverCapGlobResults: true } },
  { id: 'tool-fs', config: { readLimit: 17 } },
]);
check('used', launch('before', 'used', { patch: limits }), launch('after', 'used', { patch: limits }), 1);
const customMount = fixture('custom-mount.yml', [
  { id: 'system-prompt', config: { personaPrefix: 'Custom startup fixture.' } },
]);
check('unused', launch('before', 'unused', { patch: customMount }), launch('after', 'unused', { patch: customMount }), 1);

function summarize(rows) {
  const metrics = ['elapsedMs', 'startedMs', ...(rows[0].firstToolMs === undefined ? [] : ['firstToolMs'])];
  return {
    samples: rows.map(({ elapsedMs, startedMs, firstToolMs, workers }) =>
      ({ elapsedMs, startedMs, firstToolMs, workers: workers.length })),
    ...Object.fromEntries(metrics.map(metric => {
      const values = rows.map(row => row[metric]).toSorted((a, b) => a - b);
      return [metric, { p50: values[Math.ceil(trials * .50) - 1], p95: values[Math.ceil(trials * .95) - 1] }];
    })),
  };
}
const scenarios = {};
const warmups = 2;
for (const scenario of ['unused', 'used']) {
  const rows = { before: [], after: [] };
  for (let index = 0; index < warmups + trials; index++) {
    const order = index % 2 === 0 ? ['before', 'after'] : ['after', 'before'];
    const pair = {};
    for (const side of order) pair[side] = launch(side, scenario);
    check(scenario, pair.before, pair.after, scenario === 'used' ? 1 : 0);
    if (index < warmups) continue;
    for (const side of order) rows[side].push(pair[side]);
  }
  scenarios[scenario] = { before: summarize(rows.before), after: summarize(rows.after) };
}
const output = JSON.stringify({
  upstreamVersion: locked, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, trials, warmups,
  binaries: Object.fromEntries(Object.entries(binaries).map(([side, file]) =>
    [side, createHash('sha256').update(readFileSync(file)).digest('hex')])),
  deniedBeforeWorkerStarts: true, customLimitSchemasVerifiedOnActivation: true, customMountEager: true,
  resultsAndFileBytesEqual: true, scenarios,
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
else process.stdout.write(output);
