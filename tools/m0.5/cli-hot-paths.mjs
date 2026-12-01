import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout } from 'node:timers/promises';
import { completedTextHistory, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, count = '21', controlArg] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'Pass the locked DSH installation and candidate CLI.');
const installation = resolve(installArg);
const cli = resolve(cliArg);
const control = controlArg && resolve(controlArg);
const require = createRequire(join(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const trials = Number(count);
const priorTurns = Number(process.env.DSHR_BENCH_PRIOR_TURNS ?? '0');
assert.ok(Number.isSafeInteger(trials) && trials > 0);
assert.ok(Number.isSafeInteger(priorTurns) && priorTurns >= 0);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const scratch = mkdtempSync(join(parent, 'dshr-cli-hot-paths-'));
const home = join(scratch, 'home');
const agents = join(scratch, 'agents');
const instruction = 'Fixture from project AGENTS.md';
const skillDescription = 'Fixture from the local skill directory';
const skillBody = 'Loaded fixture skill instructions.';
function put(path, text) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
}
const patch = join(scratch, 'headless.patch.yml');
const repeatToolThreshold = Number(process.env.DSHR_BENCH_REPEAT_TOOL_THRESHOLD ?? '0');
assert.ok(Number.isSafeInteger(repeatToolThreshold) && (repeatToolThreshold === 0 || repeatToolThreshold >= 2));
put(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true },
  repeatToolThreshold === 0 ? { id: 'repeat-tool-reminder', disabled: true }
    : { id: 'repeat-tool-reminder', config: { thresholds: [repeatToolThreshold] } },
]));

const tool = (name, args) => ({ calls: [{ name, arguments: args }] });
const native = tool('read', { file_path: 'sample.txt' });
const folder = tool('working_directory', {});
const skill = tool('skill', { name: 'fixture' });
const selected = process.env.DSHR_BENCH_SCENARIOS?.split(',');
const shortCounts = process.env.DSHR_BENCH_SHORT_READ_COUNTS?.split(',').map(Number);
const sameWorkers = process.env.DSHR_BENCH_SAME_WORKERS === '1';
assert.ok(!shortCounts || (shortCounts.every(count => Number.isSafeInteger(count) && count > 0 && count <= 128)
  && new Set(shortCounts).size === shortCounts.length && (!control || sameWorkers)));
const standard = {
  native: { tools: [native, native] },
  instructions: { instructions: true, tools: [native, native] },
  directory: { directory: true, tools: [folder, folder, native, native] },
  skill: { skills: true, tools: [skill, skill, native, native] },
  combined: { directory: true, instructions: true, skills: true, tools: [folder, folder, skill, skill, native, native] },
};
const scenarioEntries = shortCounts ? shortCounts.flatMap(count => ['rust', 'dsh'].map(readBackend => [
  `read-${count}-${readBackend}`, { count, readBackend, tools: Array.from({ length: count }, () => native) },
])) : Object.entries(standard);
const scenarios = scenarioEntries.filter(([name]) => !selected || selected.includes(name)).map(([name, config]) => {
  const workspace = join(scratch, 'workspace-' + (shortCounts ? 'short-read' : name));
  put(join(workspace, '.git'), 'project root marker');
  put(join(workspace, 'sample.txt'), 'Fixture used by each scenario.\n');
  if (config.instructions) put(join(workspace, 'AGENTS.md'), instruction + '\n');
  if (config.skills) put(join(workspace, '.dsh', 'skills', 'fixture.md'),
    `---\nname: fixture\ndescription: ${skillDescription}\n---\n${skillBody}\n`);
  const script = join(scratch, name + '.json');
  put(script, JSON.stringify([...config.tools, { text: ['Hot path fixture completed.'] }]));
  const permissions = ['read', ...(config.directory ? ['working_directory'] : []), ...(config.skills ? ['skill'] : [])];
  return { name, ...config, workspace, script, permissions };
});
assert.ok(scenarios.length > 0 && (!selected || selected.length === scenarios.length));
assert.ok(!sameWorkers || control);
const labels = sameWorkers ? ['candidate', 'control'] : ['shared', 'isolated'];
const pauseMs = Number(process.env.DSHR_BENCH_PAUSE_MS ?? '0');
assert.ok(Number.isSafeInteger(pauseMs) && pauseMs >= 0);

const flags = { DSH_HOME: home, DSH_AGENTS_HOME: agents, DSHR_BENCH_IPC: '1', DSHR_BENCH_FS_STARTUP: '1',
  DSHR_BENCH_SKILLS_STARTUP: '1' };
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const canSelectDirectory = new Set();
if (control) {
  for (const executable of [cli, control]) {
    const help = spawnSync(executable, ['--help'], { encoding: 'utf8', timeout: 5000 });
    assert.ifError(help.error);
    assert.equal(help.status, 0, help.stderr);
    if (help.stdout.includes('--working-directory-backend')) canSelectDirectory.add(executable);
  }
}
const markers = (stderr, prefix) => stderr.split(/\r?\n/).filter(line => line.startsWith(prefix))
  .map(line => JSON.parse(line.slice(prefix.length)));
function runArgs(scenario, profile, id, executable) {
  return ['run', '--profile', profile, '--session', id, '--workspace', scenario.workspace,
    '--script', scenario.script, '--json', ...scenario.permissions.flatMap(name => ['--allow-tool', name]),
    ...(scenario.directory && canSelectDirectory.has(executable) ? ['--working-directory-backend', 'dsh'] : []),
    ...(scenario.readBackend ? ['--read-backend', scenario.readBackend] : []),
    '--', 'Run the hot path fixture.'];
}
function launch(executable, scenario, profile, measuredId) {
  const startTime = Date.now();
  const start = performance.now();
  const args = runArgs(scenario, profile, measuredId, executable);
  const child = spawnSync(meter ?? executable, meter ? [executable, ...args] : args,
  { cwd: scenario.workspace, env: { ...process.env, ...flags }, encoding: 'utf8', timeout: 30000 });
  const elapsedMs = performance.now() - start;
  assert.ifError(child.error);
  assert.equal(child.status, 0, child.stderr);
  const events = child.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line).event).filter(Boolean);
  const startStep = events.find(event => event.type === 'step/start');
  const firstCall = events.find(event => event.type === 'tool/call');
  const cases = events.filter(event => event.type === 'tool/result');
  assert.equal(cases.length, scenario.tools.length);
  const toolMs = {};
  for (const [index, result] of cases.entries()) {
    const call = events.find(event => event.seq === result.sourceEventSeqs[0]);
    const expected = scenario.tools[index].calls[0].name;
    assert.equal(call.data.name, expected);
    assert.notEqual(result.data.message.isError, true);
    if (expected === 'skill') assert.ok(result.data.message.content[0].text.includes(skillBody));
    (toolMs[expected] ??= []).push(result.time - call.time);
  }
  const sources = events.filter(event => event.type === 'user/message').map(event => event.data.source.kind);
  assert.equal(sources.includes('agent-instructions'), Boolean(scenario.instructions));
  assert.equal(sources.includes('skill-catalog'), Boolean(scenario.skills));
  const workers = markers(child.stderr, 'DSHR_NODE_IPC ');
  if (scenario.name === 'native' || scenario.readBackend === 'rust') assert.equal(workers.length, 0);
  if (scenario.readBackend === 'dsh') assert.equal(workers.length, 1);
  return {
    sample: { elapsedMs, firstStepMs: startStep.time - startTime, firstCallMs: firstCall.time - startTime,
      toolMs, workers: workers.length, ipc: workers[0], activation: markers(child.stderr, 'DSHR_FS_STARTUP ').at(0),
      pluginActivation: markers(child.stderr, 'DSHR_FS_JS_STARTUP ').at(0),
      skillActivation: markers(child.stderr, 'DSHR_SKILLS_STARTUP ').at(0),
      skillPluginActivation: markers(child.stderr, 'DSHR_SKILLS_JS_STARTUP ').at(0),
      phases: markers(child.stderr, 'DSHR_AGENT_PHASES ').at(0),
      writerPhases: markers(child.stderr, 'DSHR_SESSION_WRITE ').at(0),
      tree: markers(child.stderr, 'DSHR_PROCESS_TREE ').at(0) },
    results: cases.map(({ data }) => ({ content: data.message.content, meta: data.meta, error: data.error })),
    contexts: events.filter(({ type, data }) => type === 'user/message' && data.source.kind !== 'user')
      .map(({ data }) => ({ content: data.content, source: data.source })),
  };
}

function writeProfile(data) {
  const profile = data + '.json';
  put(profile, JSON.stringify({ dataDir: data, dshInstall: installation,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  return profile;
}

async function verifySharedRestart() {
  const scenario = { ...scenarios.find(({ name }) => name === 'combined'), script: join(scratch, 'restart-model.json') };
  const data = join(scratch, 'restart-data');
  const id = 'shared-restart';
  put(scenario.script, JSON.stringify([folder, skill, { ...folder, text: ['Restart checkpoint.'], delay_ms: 5000 },
    skill, { text: ['Finished after restarting.'] }]));
  const child = spawn(cli, runArgs(scenario, writeProfile(data), id, cli), {
    cwd: scenario.workspace, env: { ...process.env, ...flags }, stdio: ['ignore', 'pipe', 'pipe'], timeout: 30000,
  });
  const exit = once(child, 'close');
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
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
      const active = spawnSync('pwsh.exe', ['-NoProfile', '-NonInteractive', '-Command', query],
        { encoding: 'utf8', timeout: 4500 });
      assert.ifError(active.error);
      assert.equal(active.status, 0, active.stderr);
      assert.match(active.stdout.trim(), /^\d+$/);
      process.kill(Number(active.stdout.trim()));
    }
    assert.deepEqual(await exit, [0, null], stderr);
    assert.equal(completed, 4);
    assert.equal(markers(stderr, 'DSHR_NODE_IPC ').length, 2);
    const outputs = events.filter(({ type }) => type === 'tool/result').map(({ data }) => data.message.content);
    assert.deepEqual(outputs.slice(0, 2), outputs.slice(2));
    assert.equal(events.filter(({ type, data }) => type === 'user/message' && data.source.kind === 'skill-catalog').length, 1);
    const logged = spawnSync(cli, ['history', '--data-dir', data, '--session', id], { encoding: 'utf8', timeout: 20000 });
    assert.ifError(logged.error);
    assert.equal(logged.status, 0, logged.stderr);
    assert.deepEqual(JSON.parse(logged.stdout).events, events);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exit;
  }
}

const verifyRestart = control && !sameWorkers && !priorTurns && scenarios.some(({ name }) => name === 'combined');
if (verifyRestart) await verifySharedRestart();
const warmups = trials === 1 ? 0 : 2;
const priorEvents = completedTextHistory(priorTurns);
const samples = Object.fromEntries(scenarios.map(({ name }) => [name, []]));
for (let i = 0; i < warmups + trials; i++) {
  // Rotate the order so every case is measured throughout the same run.
  const order = [...scenarios.slice(i % scenarios.length), ...scenarios.slice(0, i % scenarios.length)];
  const shortResults = new Map();
  for (const scenario of order) {
    const id = 'hot-' + i;
    const pair = {};
    let first;
    const variants = control ? [...labels] : labels.slice(0, 1);
    if (i % 2) variants.reverse();
    for (const variant of variants) {
      const data = join(scratch, `${scenario.name}-${i}-${variant}`);
      if (priorTurns) await withDshHistory(installation, data, 'zstd', store => writeHistory(store, id, scenario.workspace, priorEvents));
      if (pauseMs) await setTimeout(pauseMs);
      const active = launch(variant === labels[0] ? cli : control, scenario, writeProfile(data), id);
      if (first) {
        assert.deepEqual(active.results, first.results);
        assert.deepEqual(active.contexts, first.contexts);
      }
      first ??= active;
      pair[variant] = active.sample;
    }
    if (control) {
      const expected = Number(Boolean(scenario.directory || scenario.skills || scenario.readBackend === 'dsh'));
      assert.equal(pair[labels[0]].workers, expected);
      assert.equal(pair[labels[1]].workers, expected + Number(!sameWorkers && scenario.name === 'combined'));
    }
    if (shortCounts) {
      const other = shortResults.get(scenario.count);
      if (other) {
        assert.deepEqual(first.results, other.results);
        assert.deepEqual(first.contexts, other.contexts);
      }
      shortResults.set(scenario.count, first);
    }
    if (i >= warmups) samples[scenario.name].push(control ? pair : pair[labels[0]]);
  }
}
const quantiles = values => {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(sorted.length * .5) - 1], p95: sorted[Math.ceil(sorted.length * .95) - 1] };
};
function summarize(rows) {
  return {
    ...Object.fromEntries(['elapsedMs', 'firstStepMs', 'firstCallMs'].map(metric => [metric, quantiles(rows.map(row => row[metric]))])),
    tools: Object.fromEntries(Object.keys(rows[0].toolMs).map(toolName => [toolName,
      rows[0].toolMs[toolName].slice(0, 2).map((_, index) => quantiles(rows.map(row => row.toolMs[toolName][index])))])),
    ...(shortCounts && rows[0].toolMs.read.length > 1 && {
      laterReadMs: quantiles(rows.flatMap(row => row.toolMs.read.slice(1))),
    }),
    ...(rows[0].phases && { phaseTotalsMs: Object.fromEntries(Object.entries(rows[0].phases)
      .filter(([, phase]) => phase.calls).map(([name]) => [name, quantiles(rows.map(row => row.phases[name].totalMs))])) }),
    ...(rows[0].writerPhases && { writerTotalsMs: Object.fromEntries(Object.keys(rows[0].writerPhases)
      .map(name => [name, quantiles(rows.map(row => row.writerPhases[name].totalMs))])) }),
    ...Object.fromEntries(['activation', 'skillActivation', 'skillPluginActivation', 'ipc'].filter(key => rows[0][key])
      .map(key => [key, Object.fromEntries(Object.keys(rows[0][key]).map(metric => [metric, quantiles(rows.map(row => row[key][metric]))]))])),
    ...(rows[0].tree && {
      cpuMs: quantiles(rows.map(({ tree }) => tree.userCpuMs + tree.kernelCpuMs)),
      peakCommitBytes: quantiles(rows.map(({ tree }) => tree.peakCommitBytes)),
    }),
  };
}
const summary = Object.fromEntries(Object.entries(samples).map(([name, rows]) => [name, control
  ? Object.fromEntries(labels.map(label => [label, summarize(rows.map(row => row[label]))]))
  : summarize(rows)]));
const output = JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, platform: process.platform, arch: arch(),
  windowsBuild: release(), processor: cpus()[0]?.model, cliSha256: createHash('sha256').update(readFileSync(cli)).digest('hex'),
  ...(control && { controlCliSha256: createHash('sha256').update(readFileSync(control)).digest('hex'),
    toolOutputsAndContextsMatch: true, ...(verifyRestart && { sharedProcessRestartVerified: true }) }),
  ...(shortCounts && { shortReadCounts: shortCounts, exactToolResultsAndContextsMatch: Boolean(control)
    || shortCounts.every(count => scenarios.filter(scenario => scenario.count === count).length === 2) }),
  trials, warmups, priorTurns, pauseMs, repeatToolThreshold, summary, samples }, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
else process.stdout.write(output);
