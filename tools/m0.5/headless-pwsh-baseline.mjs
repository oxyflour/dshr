import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, report, count = '1', permissionMode = 'read-only'] = process.argv.slice(2);
assert.ok(installation && report, 'pass the locked DSH installation and an evidence path');
assert.equal(process.platform, 'win32');
assert.ok(['read-only', 'workspace-write'].includes(permissionMode));
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 1);
const warmups = trials > 1 ? 2 : 0;
const integrated = process.env.DSHR_BENCH_DSHR_SHELL_BIN && resolve(process.env.DSHR_BENCH_DSHR_SHELL_BIN);
const idle = process.env.DSHR_BENCH_SHELL_IDLE === '1';
const compareNativeAcl = process.env.DSHR_BENCH_NATIVE_ACL === '1';
const compareDefaultAcl = process.env.DSHR_TEST_NATIVE_ACL_DEFAULT === '1';
const compareNativeWrite = process.env.DSHR_BENCH_NATIVE_PWSH_WRITE === '1';
const measureStartup = process.env.DSHR_BENCH_SHELL_STARTUP === '1';
if (compareDefaultAcl) assert.ok(compareNativeAcl, 'enable the native ACL comparison to test its default selection');
if (compareNativeWrite) assert.ok(compareDefaultAcl && permissionMode === 'workspace-write',
  'compare native workspace writes with the default ACL runner');
if (idle) assert.ok(integrated, 'the unused-grant comparison requires a packaged DSHR CLI');
if (compareNativeAcl) assert.ok(integrated && !idle, 'the ACL comparison requires an integrated CLI and tool calls');
const integratedBackends = compareNativeWrite ? ['acl', 'native-tool']
  : compareNativeAcl ? ['rust', 'acl'] : ['rust', 'dsh'];
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const install = resolve(installation);
const require = createRequire(join(install, 'package.json'));
const upstreamVersion = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-headless', 'dsh-tool-pwsh', 'dsh-pwsh-local', 'dsh-pwsh-sandbox']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, upstreamVersion);
}

const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const prefix = join(parent, 'dshr-pwsh-baseline-');
const workspaceWrites = permissionMode === 'workspace-write' && !idle;
const root = integrated || workspaceWrites ? await privateShellRoot(prefix) : await mkdtemp(prefix);
const workspace = join(root, 'workspace');
const shellTemp = join(root, 'temp');
const patch = join(root, 'headless.patch.yml');
const data = join(root, 'sessions');
const profile = join(root, 'dshr.json');
const task = idle ? 'Answer the fixed test without using a tool.'
  : `Run four fixed ${permissionMode} PowerShell fixture commands.`;
await mkdir(workspace);
if (workspaceWrites) await mkdir(shellTemp);
if (integrated) await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home: join(root, 'home'), patches: [patch] } }));
const commands = Array.from({ length: idle ? 0 : 4 }, (_, index) => {
  const marker = 'dshr_shell_fixture_' + (index + 1);
  const file = `${marker}.txt`;
  return {
    name: 'pwsh', id: 'tool_' + marker, property: 'command', text: marker,
    ...(workspaceWrites && { file: join(workspace, file) }),
    args: { description: workspaceWrites ? 'Write and read back a fixed file' : 'Write a fixed test marker to stdout', command: workspaceWrites
      ? `Set-Content -LiteralPath '${file}' -Value '${marker}' -ErrorAction Stop; Get-Content -LiteralPath '${file}' -ErrorAction Stop`
      : `Write-Output '${marker}'` },
  };
});

async function checkWorkspaceWrites() {
  for (const { file, text } of commands) {
    assert.equal((await readFile(file, 'utf8')).trim(), text);
    await rm(file);
  }
}

let active;
const server = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    req.setEncoding('utf8');
    let body = '';
    for await (const part of req) body += part;
    const input = JSON.parse(body);
    const index = active.requests.length;
    active.requests.push(performance.now());
    assert.ok(index <= commands.length);
    assert.ok(input.tools.some(tool => tool.name === 'pwsh' && tool.input_schema.properties.command));
    assert.ok(!input.tools.some(tool => tool.name === 'bash'));
    const results = input.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result');
    assert.equal(results.length, index);
    for (const [offset, result] of results.entries()) {
      const command = commands[offset];
      assert.equal(result.tool_use_id, command.id);
      assert.notEqual(result.is_error, true, JSON.stringify(result.content));
      assert.match(JSON.stringify(result.content), new RegExp(command.text));
    }
    const next = index === commands.length ? 'text' : [commands[index]];
    const filtered = { ...input, messages: input.messages.map(message => ({
      ...message, content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(filtered, next, workspace, false, task));
  } catch (error) {
    active.errors.push(error.message);
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

const endpoint = 'http://127.0.0.1:' + server.address().port;
const loopbackGuard = new URL('./loopback-only.mjs', import.meta.url).href;
await writeFile(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true },
  { id: 'agent-instructions', disabled: true },
  { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  { id: 'llm-deepseek', config: { reasoningEffort: 'off', baseURL: endpoint, apiKeyEnv: 'DSHR_FIXTURE_MODEL_KEY' } },
]));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
Object.assign(env, {
  DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: endpoint,
  DSHR_FIXTURE_MODEL_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(server.address().port),
  DSHR_BENCH_JOB: '1', DSHR_BENCH_IPC: '1',
  ...(workspaceWrites && { TEMP: shellTemp, TMP: shellTemp }),
  ...(measureStartup && { DSHR_BENCH_SHELL_STARTUP: '1' }),
});
const execute = promisify(execFile);
const options = { cwd: workspace, env, encoding: 'utf8', timeout: 55_000, maxBuffer: 4 * 1024 * 1024 };
const cli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const trace = process.env.DSHR_BENCH_TRACE_SHELL === '1';
const candidate = process.env.DSHR_BENCH_JOB_BIN && resolve(process.env.DSHR_BENCH_JOB_BIN);
assert.ok(Number(Boolean(candidate)) + Number(trace) + Number(Boolean(integrated)) <= 1,
  'select a single comparison or trace mode');
const traceFlag = [];
const tracePrefix = 'DSHR_PWSH_RUNNER_TRACE ';
if (trace) {
  const observer = join(root, 'observe-windows-job.mjs');
  await writeFile(observer, `
import childProcess from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';
const spawn = childProcess.spawn;
childProcess.spawn = function (file, args, options) {
  if (options?.env?.DSH_SUBPROCESS_RUNNER !== 'windows') return spawn.apply(this, arguments);
  const launched = performance.now();
  const child = spawn.apply(this, arguments);
  let launchToSpawnMs;
  child.once('spawn', () => { launchToSpawnMs = performance.now() - launched; });
  child.once('message', message => {
    if (message?.type !== 'target-exit') return;
    const row = { launchTime: performance.timeOrigin + launched, launchToSpawnMs,
      launchToResultMs: performance.now() - launched };
    process.stderr.write(${JSON.stringify(tracePrefix)} + JSON.stringify(row) + '\\n');
  });
  return child;
};
syncBuiltinESMExports();
`);
  traceFlag.push('--import', pathToFileURL(observer).href);
}
const nativeJobFlag = [];
const nativeMarker = 'DSHR_NATIVE_JOB';
if (candidate) {
  const launcher = join(root, 'native-windows-job.mjs');
  const adapter = new URL('../../crates/plugin-host/src/windows-job.mjs', import.meta.url);
  const upstreamRunner = require.resolve('@deepseek-ai/dsh-subprocess-local/runner');
  await writeFile(launcher, `import { installWindowsJob } from ${JSON.stringify(adapter.href)};
installWindowsJob(${JSON.stringify(candidate)}, ${JSON.stringify(upstreamRunner)},
  () => process.stderr.write(${JSON.stringify(nativeMarker + '\n')}));\n`);
  nativeJobFlag.push('--import', pathToFileURL(launcher).href);
}

async function headless(variant = 'stock') {
  active = { errors: [], requests: [] };
  const rustCli = integratedBackends.includes(variant);
  const nativeTool = variant === 'native-tool';
  const program = rustCli ? integrated : process.execPath;
  const entry = rustCli ? ['headless', '--profile', profile, '--allow-tool', 'pwsh', '--model', 'deepseek-flash',
    ...(variant === 'dsh' ? ['--shell-job-backend', 'dsh'] : []),
    ...(compareNativeAcl && variant === 'rust' ? ['--shell-acl-backend', 'dsh'] : []),
    ...(workspaceWrites && rustCli && !nativeTool ? ['--shell-tool-backend', 'dsh'] : []),
    ...(variant === 'acl' && !compareDefaultAcl ? ['--shell-acl-backend', 'rust'] : [])]
    : ['--import', loopbackGuard, ...(variant === 'native' ? nativeJobFlag : traceFlag),
      cli, '--profile', 'headless', '--patch', patch];
  const flags = [...entry, '--permission-mode', permissionMode, '--approval-policy', 'never', '--json', '--', task];
  const started = performance.now();
  let result, finalAt;
  try {
    const child = execute(meter || program, meter ? [program, ...flags] : flags, options);
    const output = createInterface({ input: child.child.stdout });
    output.on('line', line => {
      if (line.includes('"type":"final"') && JSON.parse(line).type === 'final') finalAt = performance.now();
    });
    result = await child;
  } catch (error) {
    throw new Error(`${error.stderr ?? ''}\n${active.errors.join('\n')}`, { cause: error });
  }
  const elapsedMs = performance.now() - started;
  if (workspaceWrites) await checkWorkspaceWrites();
  assert.equal(typeof finalAt, 'number', 'missing final Headless record');
  const nativeLaunches = result.stderr.split(/\r?\n/).filter(line => line === nativeMarker).length;
  assert.equal(nativeLaunches, ['native', 'rust', 'acl', 'native-tool'].includes(variant) ? commands.length : 0);
  const aclLaunches = result.stderr.split(/\r?\n/).filter(line => line === 'DSHR_NATIVE_ACL').length;
  const writeAclLaunches = result.stderr.split(/\r?\n/).filter(line => line === 'DSHR_NATIVE_WRITE_ACL').length;
  if (compareNativeAcl) {
    assert.equal(aclLaunches, variant === 'acl' && !workspaceWrites ? commands.length : 0);
    assert.equal(writeAclLaunches, (variant === 'acl' || nativeTool) && workspaceWrites ? commands.length : 0);
  }
  const workers = result.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  if (nativeTool) {
    assert.equal(workers, 0);
    assert.equal(result.stderr.split(/\r?\n/).filter(line => line === 'DSHR_RUST_PWSH').length,
      measureStartup ? commands.length : 0);
  }
  if (idle && rustCli) assert.equal(workers, variant === 'rust' ? 0 : 1);
  const shellOpenPrefix = 'DSHR_SHELL_OPEN ';
  const startupRecord = result.stderr.split(/\r?\n/).find(line => line.startsWith(shellOpenPrefix));
  const shellStartup = startupRecord && JSON.parse(startupRecord.slice(shellOpenPrefix.length));
  if (measureStartup && rustCli && !idle && !nativeTool) {
    assert.ok(shellStartup);
    for (const value of [shellStartup.connectMs, shellStartup.totalMs, shellStartup.node.pluginImportMs,
      shellStartup.node.pluginMountMs, shellStartup.node.declarationMs]) assert.ok(Number.isFinite(value) && value >= 0);
  }
  const resource = result.stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (meter) assert.ok(resource, result.stderr);
  assert.deepEqual(active.errors, []);
  assert.equal(active.requests.length, commands.length + 1);
  const notifications = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(notifications.at(-1).reason.kind, 'completed');
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(notifications[0].sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const results = events.filter(event => event.type === 'tool/result');
  assert.equal(results.length, commands.length);
  const callToResultMs = results.map((event, index) => {
    const call = events[event.sourceEventSeqs[0]];
    assert.equal(call.type, 'tool/call');
    assert.equal(call.data.name, 'pwsh');
    assert.equal(event.data.message.toolCallId, commands[index].id);
    assert.equal(event.data.message.isError, false);
    assert.match(JSON.stringify(event.data.message.content), new RegExp(commands[index].text));
    return event.time - call.time;
  });
  let runners;
  if (trace) {
    const observed = result.stderr.split(/\r?\n/).filter(line => line.startsWith(tracePrefix))
      .map(line => JSON.parse(line.slice(tracePrefix.length)));
    runners = results.map(event => {
      const { time } = events[event.sourceEventSeqs[0]];
      const matches = observed.filter(row => row.launchTime >= time - 2 && row.launchTime < event.time);
      assert.equal(matches.length, 1, 'one Windows Job runner per model tool call');
      const [{ launchTime, launchToSpawnMs, launchToResultMs }] = matches;
      assert.ok(launchToResultMs >= launchToSpawnMs);
      return { callToRunnerMs: launchTime - time, launchToSpawnMs, launchToResultMs,
        runnerResultToToolResultMs: event.time - launchTime - launchToResultMs };
    });
  }
  return { elapsedMs, afterFinalMs: started + elapsedMs - finalAt, firstRequestMs: active.requests[0] - started, callToResultMs, workers, ...(runners && { runners }),
    ...(shellStartup && { shellStartup }),
    ...((candidate || integrated) && { nativeLaunches }),
    ...(compareNativeAcl && { aclLaunches, ...(workspaceWrites && { writeAclLaunches }) }),
    ...(resource && { processTree: JSON.parse(resource.slice('DSHR_PROCESS_TREE '.length)) }),
    results: results.map(event => ({ content: event.data.message.content, meta: event.data.meta })),
  };
}

async function direct() {
  const elapsed = [];
  const { DEEPSEEK_API_KEY, DEEPSEEK_BASE_URL, ...shellEnv } = env;
  for (const { args, text } of commands) {
    const started = performance.now();
    const { stdout } = await execute('pwsh.exe', ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', args.command],
      { ...options, env: shellEnv });
    elapsed.push(performance.now() - started);
    assert.equal(stdout.trim(), text);
  }
  if (workspaceWrites) await checkWorkspaceWrites();
  return elapsed;
}

async function windowsBashAvailability() {
  for (const name of ['dsh-tool-bash', 'dsh-bash-sandbox']) {
    assert.equal(require('@deepseek-ai/' + name + '/package.json').version, upstreamVersion);
  }
  const script = join(root, 'bash-availability.json');
  await writeFile(script, JSON.stringify([
    { calls: [{ name: 'bash', arguments: { description: 'Print a fixture marker', command: 'printf bash-fixture' } }] },
    { text: ['Windows shell availability checked.'] },
  ]));
  const common = ['headless', '--profile', profile, '--workspace', workspace];
  const fixture = ['--script', script, '--permission-mode', 'read-only', '--approval-policy', 'never',
    '--json', '--', 'Check the Windows shell tool availability.'];
  await assert.rejects(execute(integrated, [...common, '--allow-tool', 'bash', ...fixture], options), error => {
    assert.equal(error.code, 1);
    assert.deepEqual(JSON.parse(error.stdout), { type: 'error', message: 'unknown allowed tool bash' });
    assert.ok(!error.stderr.includes('DSHR_NODE_IPC '));
    return true;
  });
  const run = await execute(integrated, [...common, ...fixture], options);
  const final = run.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
  assert.equal(final.reason.kind, 'completed');
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(final.sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const outcome = events.find(event => event.type === 'tool/result');
  assert.equal(events[outcome.sourceEventSeqs[0]].data.name, 'bash');
  assert.equal(outcome.data.error.code, 'TOOL_NOT_FOUND');
  assert.ok(!run.stderr.includes('DSHR_NODE_IPC '));
  return { platform: process.platform, stockBashAdvertised: false, stockPowerShellAdvertised: true,
    rustBashGrantRejected: true, rustBashResult: outcome.data.error.code, rustNodeWorkerStarted: false,
    originalLogReadback: true };
}

const samples = [];
let windowsShellAvailability;
try {
  for (let i = 0; i < trials + warmups; i++) {
    const workloads = integrated ? { stock: () => headless(),
      ...Object.fromEntries(integratedBackends.map(name => [name, () => headless(name)])) }
      : candidate ? { stock: () => headless(), native: () => headless('native') } : { stock: () => headless(), direct };
    const entries = Object.entries(workloads);
    if (compareNativeWrite && i === 0) entries.unshift(entries.pop());
    if (i % 2) entries.reverse();
    const sample = {};
    for (const [name, run] of entries) sample[name] = await run();
    if (candidate) assert.deepEqual(sample.stock.results, sample.native.results);
    if (integrated) {
      for (const name of integratedBackends) {
        assert.deepEqual(sample.stock.results, sample[name].results);
        delete sample[name].results;
      }
    }
    delete sample.stock.results;
    if (candidate) delete sample.native.results;
    if (i >= warmups) samples.push(sample);
  }
  if (idle) windowsShellAvailability = await windowsBashAvailability();
} finally {
  server.close();
}
function quantiles(values) {
  if (idle && values.every(value => value === undefined)) return null;
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(values.length * .5) - 1], p95: sorted[Math.ceil(values.length * .95) - 1] };
}
await writeFile(resolve(report), JSON.stringify({ upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, arch: arch(), windowsBuild: release(),
  trials, warmups, permissionMode, originalLogReadback: true,
  ...(workspaceWrites && { verifiedWorkspaceWrites: commands.length }),
  ...(compareDefaultAcl && { defaultAclSelectionVerified: true }),
  ...(compareNativeWrite && { nativeWorkspaceWritesWithoutNode: true }),
  ...(idle && { workload: 'PowerShell advertised and unused', calls: 0, windowsShellAvailability }),
  ...(integrated ? { integratedCliSha256: createHash('sha256').update(await readFile(integrated)).digest('hex'),
    toolResultsAndMetadataMatch: true } : candidate ? { candidateSha256: createHash('sha256').update(await readFile(candidate)).digest('hex'),
    toolResultsAndMetadataMatch: true } : { directIsUnsandboxedProcessReference: true }),
  ...(trace && { runnerTrace: true }),
  summary: {
    stockElapsedMs: quantiles(samples.map(({ stock }) => stock.elapsedMs)),
    stockAfterFinalMs: quantiles(samples.map(({ stock }) => stock.afterFinalMs)),
    stockFirstRequestMs: quantiles(samples.map(({ stock }) => stock.firstRequestMs)),
    stockFirstCallToResultMs: quantiles(samples.map(({ stock }) => stock.callToResultMs[0])),
    stockLaterCallToResultMs: quantiles(samples.flatMap(({ stock }) => stock.callToResultMs.slice(1))),
    ...(meter && { stockPeakCommitBytes: quantiles(samples.map(({ stock }) => stock.processTree.peakCommitBytes)) }),
    ...(integrated ? Object.fromEntries(integratedBackends.map(name => {
      const variants = samples.map(sample => sample[name]);
      return [name, { elapsedMs: quantiles(variants.map(trial => trial.elapsedMs)),
        afterFinalMs: quantiles(variants.map(trial => trial.afterFinalMs)),
        firstRequestMs: quantiles(variants.map(trial => trial.firstRequestMs)),
        firstCallToResultMs: quantiles(variants.map(trial => trial.callToResultMs[0])),
        laterCallToResultMs: quantiles(variants.flatMap(trial => trial.callToResultMs.slice(1))),
        ...(measureStartup && !idle && name !== 'native-tool' && { shellStartupMs: Object.fromEntries([
          ['connect', trial => trial.shellStartup.connectMs], ['open', trial => trial.shellStartup.totalMs],
          ['pluginImport', trial => trial.shellStartup.node.pluginImportMs],
          ['pluginMount', trial => trial.shellStartup.node.pluginMountMs],
          ['declaration', trial => trial.shellStartup.node.declarationMs],
        ].map(([phase, get]) => [phase, quantiles(variants.map(get))])) }),
        ...(meter && { peakCommitBytes: quantiles(variants.map(trial => trial.processTree.peakCommitBytes)) }) }];
    })) : candidate ? {
      nativeElapsedMs: quantiles(samples.map(({ native }) => native.elapsedMs)),
      nativeFirstRequestMs: quantiles(samples.map(({ native }) => native.firstRequestMs)),
      nativeFirstCallToResultMs: quantiles(samples.map(({ native }) => native.callToResultMs[0])),
      nativeLaterCallToResultMs: quantiles(samples.flatMap(({ native }) => native.callToResultMs.slice(1))),
    } : { directProcessMs: quantiles(samples.flatMap(({ direct }) => direct)) }),
  }, samples }, null, 2) + '\n');
