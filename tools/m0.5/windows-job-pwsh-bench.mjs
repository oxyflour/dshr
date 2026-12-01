import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { installWindowsJob } from '../../crates/plugin-host/src/windows-job.mjs';
import { privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, nativeJob, report, count = '21', permissionMode = 'read-only'] = process.argv.slice(2);
assert.ok(installation && nativeJob && report, 'pass the locked DSH installation, Rust job meter, and evidence path');
assert.equal(process.platform, 'win32');
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const warmups = trials > 1 ? 2 : 0;
const require = createRequire(resolve(installation, 'package.json'));
const upstreamVersion = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh-subprocess-local/package.json').version, upstreamVersion);
const load = name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SubprocessLocal }] = await Promise.all([load('cordis'), load('dsh-subprocess-local')]);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const candidate = process.env.DSHR_BENCH_JOB_BIN && resolve(process.env.DSHR_BENCH_JOB_BIN);
const acl = process.env.DSHR_BENCH_WINDOWS_ACL === '1';
const nativeAcl = process.env.DSHR_BENCH_NATIVE_ACL_BIN && resolve(process.env.DSHR_BENCH_NATIVE_ACL_BIN);
assert.ok(['read-only', 'workspace-write'].includes(permissionMode));
const workspaceWrites = permissionMode === 'workspace-write';
assert.ok(!workspaceWrites || acl, 'workspace-write requires the ACL comparison');
if (nativeAcl) assert.ok(acl, 'the native ACL candidate requires DSHR_BENCH_WINDOWS_ACL=1');
let runner;
if (acl) {
  assert.ok(candidate, 'set DSHR_BENCH_JOB_BIN to a packaged CLI for the ACL comparison');
  assert.equal(require('@deepseek-ai/dsh-sandbox-windows-acl/package.json').version, upstreamVersion);
  runner = require.resolve('@deepseek-ai/dsh-sandbox-windows-acl/runner');
}
const prefix = join(parent, 'dshr-windows-job-');
const root = await (acl ? privateShellRoot(prefix) : mkdtemp(prefix));
const workspace = join(root, 'workspace');
const temp = join(root, 'temp');
await Promise.all([mkdir(workspace), mkdir(temp)]);
if (workspaceWrites) process.env.TEMP = process.env.TMP = temp;
const execute = promisify(execFile);
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
const context = new Context();
const samples = [];
let writePolicyPreparationMs;
let managedTemp;

try {
  await context.plugin(SubprocessLocal);
  const program = await context.subprocess.resolveExecutable('pwsh.exe', env);
  const marker = 'dshr_windows_job_fixture';
  const file = 'dshr_windows_job_fixture.txt';
  const script = workspaceWrites
    ? `Set-Content -LiteralPath '${file}' -Value '${marker}' -ErrorAction Stop; Get-Content -LiteralPath '${file}' -ErrorAction Stop`
    : `Write-Output '${marker}'`;
  const args = ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', script];
  const options = { cwd: workspace, env, encoding: 'utf8', timeout: 10_000 };
  const command = [program, ...args];
  const aclCommand = [process.execPath, runner, '--workspace', workspace, '--temp', temp, '--mode', permissionMode, '--'];
  function start(argv) {
    return context.subprocess.spawn({ argv, cwd: workspace,
      env, stdio: { stdin: 'ignore', stdout: { maxBytes: 4096 }, stderr: { maxBytes: 4096 } },
      graceMs: 500, signal: AbortSignal.timeout(10_000) });
  }
  async function check(handle) {
    assert.deepEqual(await handle.done, { exitCode: 0, signal: null });
    await handle.waitForExit();
    assert.equal(handle.collected.stdout.readFrom(0).text.trim(), marker);
    assert.equal(handle.collected.stderr.readFrom(0).text.trim(), '');
  }
  async function direct([application, ...argv]) {
    const { stdout, stderr } = await execute(application, argv, options);
    assert.equal(stdout.trim(), marker);
    assert.equal(stderr.trim(), '');
  }
  async function nativeRunner(argv, useNativeAcl = false) {
    let launches = [];
    const undo = installWindowsJob(useNativeAcl ? nativeAcl : candidate,
      require.resolve('@deepseek-ai/dsh-subprocess-local/runner'), restricted => launches.push(restricted),
      useNativeAcl ? runner : undefined, workspaceWrites);
    try { await check(start(argv)); } finally { undo(); }
    assert.deepEqual(launches, [useNativeAcl]);
  }
  const variants = {
    direct: () => direct(command),
    originalJob: () => check(start(command)),
    async rustJobMeter() {
      const { stdout, stderr } = await execute(resolve(nativeJob), [program, ...args], options);
      assert.equal(stdout.trim(), marker);
      assert.match(stderr, /DSHR_PROCESS_TREE \{/);
    },
  };
  if (candidate) variants.nativeRunner = () => nativeRunner(command);
  if (acl) {
    let wrapped = [...aclCommand, ...command];
    if (workspaceWrites) {
      assert.equal(require('@deepseek-ai/dsh-sandbox-local/package.json').version, upstreamVersion);
      await context.plugin((await load('dsh-sandbox-local')).default);
      const policy = { mode: permissionMode, workspaceRoot: workspace, sessionId: `session-${randomUUID()}` };
      const started = performance.now();
      wrapped = (await context.sandbox.confine(command, policy)).argv;
      writePolicyPreparationMs = performance.now() - started;
      assert.equal(wrapped[1], runner);
      assert.ok(wrapped.includes('--write-sid') && wrapped.includes('--temp-write-sid'));
      managedTemp = wrapped[wrapped.indexOf('--temp') + 1];
      assert.ok(managedTemp && (await stat(managedTemp)).isDirectory());
    }
    variants.aclDirect = () => direct(wrapped);
    variants.aclOriginalJob = () => check(start(wrapped));
    variants.aclNativeRunner = () => nativeRunner(wrapped);
    if (nativeAcl) variants.aclNativeToken = () => nativeRunner(wrapped, true);
    if (nativeAcl && !workspaceWrites) {
      const inside = join(workspace, 'denied.txt');
      const outside = join(temp, 'denied.txt');
      await writeFile(join(workspace, 'readable.txt'), marker);
      const script = `foreach ($target in @('.\\denied.txt','..\\temp\\denied.txt')) {
        try { Set-Content -LiteralPath $target -Value 'unexpected' -ErrorAction Stop; exit 42 }
        catch [System.UnauthorizedAccessException] {}
      }
      $value = & (Join-Path $PSHOME 'pwsh.exe') -NoLogo -NoProfile -NonInteractive -Command 'Get-Content -LiteralPath .\\readable.txt'
      if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
      Write-Output $value`;
      const protectedCall = [...aclCommand, ...command.slice(0, -1), script];
      await nativeRunner(protectedCall);
      await nativeRunner(protectedCall, true);
      for (const path of [inside, outside]) await assert.rejects(stat(path), { code: 'ENOENT' });
    }
  }
  const names = Object.keys(variants);
  for (let i = 0; i < trials + warmups; i++) {
    const sample = {};
    const offset = i % names.length;
    for (const name of [...names.slice(offset), ...names.slice(0, offset)]) {
      const started = performance.now();
      await variants[name]();
      sample[name] = performance.now() - started;
      if (workspaceWrites) {
        const path = join(workspace, file);
        assert.equal((await readFile(path, 'utf8')).trim(), marker);
        await rm(path);
      }
    }
    if (i >= warmups) samples.push(sample);
  }
} finally {
  await context.fiber.dispose();
}
if (managedTemp) await assert.rejects(stat(managedTemp), { code: 'ENOENT' });

function percentiles(values) {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(trials * .50) - 1], p95: sorted[Math.ceil(trials * .95) - 1] };
}
const summary = Object.fromEntries(Object.keys(samples[0]).map(name =>
  [name, percentiles(samples.map(sample => sample[name]))]));
const aclOverheadMs = acl && Object.fromEntries([
  ['direct', 'aclDirect'], ['originalJob', 'aclOriginalJob'], ['nativeRunner', 'aclNativeRunner'],
].map(([plain, confined]) => [plain, percentiles(samples.map(sample => sample[confined] - sample[plain]))]));
await writeFile(resolve(report), JSON.stringify({ upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, arch: arch(), windowsBuild: release(),
  processor: cpus()[0].model, trials, warmups, useAclSandbox: acl, ...(acl && { permissionMode, aclOverheadMs }),
  ...(workspaceWrites && { verifiedWorkspaceWrites: true, sessionManagedWriteGrants: true,
    sessionTempRemovedAtDispose: true, writePolicyPreparationMs }),
  ...(candidate && { cliSha256: createHash('sha256').update(await readFile(candidate)).digest('hex') }),
  ...(nativeAcl && { nativeAclCliSha256: createHash('sha256').update(await readFile(nativeAcl)).digest('hex'),
    ...(!workspaceWrites && { testedWriteDenialAndPipedDescendant: true }),
    nativeAclPairedSavingsMs: percentiles(samples.map(sample => sample.aclNativeRunner - sample.aclNativeToken)) }),
  summary, samples }, null, 2) + '\n');
