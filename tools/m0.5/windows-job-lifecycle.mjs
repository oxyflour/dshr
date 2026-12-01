import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { installWindowsJob } from '../../crates/plugin-host/src/windows-job.mjs';
import { privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, candidateArg, report, supervisor = ''] = process.argv.slice(2);
assert.ok(installation && candidateArg && report, 'pass the locked DSH, candidate and report path');
const candidate = resolve(candidateArg);
const testReadOnlyAcl = process.env.DSHR_TEST_READ_ONLY_ACL === '1';
const testWriteAcl = process.env.DSHR_TEST_NATIVE_WRITE_ACL === '1';
const require = createRequire(resolve(installation, 'package.json'));
const upstreamVersion = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh-subprocess-local/package.json').version, upstreamVersion);
const upstreamRunner = require.resolve('@deepseek-ai/dsh-subprocess-local/runner');
const upstreamAclRunner = testReadOnlyAcl || testWriteAcl ? require.resolve('@deepseek-ai/dsh-sandbox-windows-acl/runner') : undefined;
const load = name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SubprocessLocal }] = await Promise.all([load('cordis'), load('dsh-subprocess-local')]);
const context = new Context();
await context.plugin(SubprocessLocal);
if (testWriteAcl) {
  assert.equal(require('@deepseek-ai/dsh-sandbox-local/package.json').version, upstreamVersion);
  await context.plugin((await load('dsh-sandbox-local')).default);
}
const prefix = join(tmpdir(), 'dshr-job-lifecycle-');
const root = await (upstreamAclRunner ? privateShellRoot(prefix) : mkdtemp(prefix));
const workspace = join(root, '中文 workspace');
const temp = join(root, 'acl temp');
await Promise.all([mkdir(workspace), ...(upstreamAclRunner ? [mkdir(temp)] : [])]);
if (testWriteAcl) process.env.TEMP = process.env.TMP = temp;
const marker = '中文 "fixture" \\';
const descendant = `const { spawn } = require('node:child_process');
const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 15000)'], { detached: true, stdio: 'ignore', windowsHide: true });
child.once('spawn', () => process.stdout.write(String(child.pid) + '\\n', () => child.unref()));`;
const launches = { stock: 0, native: 0 };

function start(mode, argv, { stdin = 'ignore', signal = AbortSignal.timeout(9000), env = { DSHR_JOB_LIFECYCLE: marker } } = {}) {
  const uninstall = mode === 'native' ? installWindowsJob(candidate, upstreamRunner, () => { launches.native++; }) : undefined;
  try {
    return context.subprocess.spawn({ argv, cwd: workspace, env,
      stdio: { stdin, stdout: { maxBytes: 8192 }, stderr: { maxBytes: 8192 } }, graceMs: 500, signal });
  } finally {
    uninstall?.();
  }
}

async function checkAcl(native, mode) {
  let launches = 0;
  const workspaceWrite = mode === 'workspace-write';
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
      .includes(name.toLowerCase())));
  const pwsh = await context.subprocess.resolveExecutable('pwsh.exe', env);
  let prefix = [process.execPath, upstreamAclRunner, '--workspace', workspace, '--temp', temp, '--mode', mode, '--'];
  if (workspaceWrite) {
    const scoped = await context.sandbox.confine([pwsh], { mode, workspaceRoot: workspace, sessionId: `session-${randomUUID()}` });
    prefix = scoped.argv.slice(0, -1);
    assert.ok(prefix.includes('--write-sid') && prefix.includes('--temp-write-sid'));
  }
  const childCommand = `$ErrorActionPreference = 'Stop'
    $child = Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -NoNewWindow -PassThru -WorkingDirectory '${workspace.replaceAll("'", "''")}' -ArgumentList '-NoLogo -NoProfile -NonInteractive -Command Start-Sleep -Seconds 15'
    Write-Output $child.Id`;
  function startAcl(script, signal, { program = pwsh, scope = prefix } = {}) {
    const undo = installWindowsJob(candidate, upstreamRunner, restricted => {
      assert.equal(restricted, native);
      launches++;
    }, native ? upstreamAclRunner : undefined, workspaceWrite);
    try {
      return start('stock', [...scope, program, '-NoLogo', '-NoProfile', '-NonInteractive', '-Command', script], { signal, env });
    } finally { undo(); }
  }
  const natural = startAcl(childCommand);
  const result = await natural.done;
  assert.deepEqual(result, { exitCode: 0, signal: null }, natural.collected.stderr.readFrom(0).text.trim());
  const pid = Number(natural.collected.stdout.readFrom(0).text.trim());
  assert.ok(Number.isSafeInteger(pid) && pid > 0,
    `${mode} fixture failed to create a descendant: ${natural.collected.stderr.readFrom(0).text.trim()}`);
  await gone(pid);
  await natural.waitForExit();

  const controller = new AbortController();
  const started = startAcl(`${childCommand}\nStart-Sleep -Seconds 15`, controller.signal);
  const outcome = started.done.catch(error => ({ name: error.name, message: error.message }));
  const deadline = performance.now() + 5000;
  let child;
  while (performance.now() < deadline) {
    child = Number(started.collected.stdout.readFrom(0).text.trim());
    if (child > 0) break;
    await setTimeout(20);
  }
  try {
    assert.ok(Number.isSafeInteger(child) && child > 0 && alive(child), `${mode} descendant did not start`);
  } finally {
    controller.abort(new Error('stop the confined process tree'));
    await outcome;
    await started.waitForExit();
  }
  await gone(child);
  const missing = startAcl('', undefined, { program: join(workspace, 'missing.exe') });
  assert.deepEqual(await missing.done, { exitCode: 127, signal: null });
  assert.match(missing.collected.stderr.readFrom(0).text, /^windows-acl-run:/m);
  await missing.waitForExit();
  if (workspaceWrite) {
    const scope = prefix.slice();
    const write = scope.indexOf('--write-sid') + 1;
    scope[write] = scope[scope.indexOf('--temp-write-sid') + 1];
    const invalid = startAcl("Write-Output 'unexpected launch'", undefined, { scope });
    assert.deepEqual(await invalid.done, { exitCode: 127, signal: null });
    assert.match(invalid.collected.stderr.readFrom(0).text, /^windows-acl-run:/m);
    assert.equal(invalid.collected.stdout.readFrom(0).text, '');
    await invalid.waitForExit();

    const sibling = await context.sandbox.confine([pwsh], { mode, workspaceRoot: workspace, sessionId: `session-${randomUUID()}` });
    const siblingTemp = sibling.argv[sibling.argv.indexOf('--temp') + 1];
    assert.notEqual(siblingTemp, prefix[prefix.indexOf('--temp') + 1]);
    const siblingFile = join(siblingTemp, 'unexpected.txt');
    const separated = startAcl(`Set-Content -LiteralPath '${siblingFile.replaceAll("'", "''")}' -Value 'unexpected' -ErrorAction Stop`);
    assert.notEqual((await separated.done).exitCode, 0);
    await separated.waitForExit();
    await assert.rejects(stat(siblingFile), { code: 'ENOENT' });
  }
  assert.equal(launches, workspaceWrite ? 5 : 3);
  return { descendantReapedOnNormalExit: true, descendantReapedOnCancel: true, spawnFailureIsAclUnavailable: true,
    ...(workspaceWrite && { mismatchedGrantFailsBeforeSpawn: true, siblingSessionTempWriteDenied: true }) };
}

function alive(pid) {
  try { process.kill(pid, 0); return true; } catch (error) {
    if (error.code === 'ESRCH') return false;
    throw error;
  }
}

async function gone(pid) {
  const deadline = performance.now() + 5000;
  while (alive(pid) && performance.now() < deadline) await setTimeout(20);
  assert.equal(alive(pid), false, 'a managed descendant survived');
}

async function tree(mode) {
  const handle = start(mode, [process.execPath, '-e', descendant]);
  assert.deepEqual(await handle.done, { exitCode: 0, signal: null });
  const output = handle.collected.stdout.readFrom(0).text.trim();
  const pid = Number(output);
  assert.ok(Number.isSafeInteger(pid) && pid > 0, `${mode} did not emit a descendant PID: ${JSON.stringify(output)}`);
  assert.ok(alive(pid), `${mode} descendant ${pid} exited before its tree was terminated`);
  return { handle, pid };
}

async function abortRunning(mode) {
  const cancellation = new AbortController();
  const handle = start(mode, [process.execPath, '-e', 'console.log(process.pid); setTimeout(() => {}, 15000)'],
    { signal: cancellation.signal });
  const outcome = handle.done.then(result => result, error => ({ name: error.name, message: error.message }));
  const deadline = performance.now() + 5000;
  let pid;
  while (performance.now() < deadline) {
    pid = Number(handle.collected.stdout.readFrom(0).text.trim());
    if (pid > 0) break;
    await setTimeout(20);
  }
  assert.ok(Number.isSafeInteger(pid) && pid > 0 && alive(pid));
  cancellation.abort(new Error('caller stopped a running tool'));
  const result = await outcome;
  await handle.waitForExit();
  await gone(pid);
  return result;
}

if (supervisor) {
  // The test parent kills this process after it receives the PID of the owned descendant.
  const { pid } = await tree(supervisor);
  process.stdout.write(`${pid}\n`);
  await setTimeout(10_000);
  await context.fiber.dispose();
} else {
  const cases = {};
  try {
    for (const mode of ['stock', 'native']) {
      const inspect = `const fs = require('node:fs');
console.log(JSON.stringify({ cwd: process.cwd(), env: process.env.DSHR_JOB_LIFECYCLE,
  argv: process.argv.slice(1), stdin: fs.readFileSync(0, 'utf8') }));
console.error('stderr marker'); process.exitCode = 7;`;
      const handle = start(mode, [process.execPath, '-e', inspect, marker, ''], { stdin: { data: marker } });
      assert.deepEqual(await handle.done, { exitCode: 7, signal: null });
      await handle.waitForExit();
      assert.deepEqual(JSON.parse(handle.collected.stdout.readFrom(0).text), {
        cwd: workspace, env: marker, argv: [marker, ''], stdin: marker,
      });
      assert.equal(handle.collected.stderr.readFrom(0).text.trim(), 'stderr marker');

      const missing = start(mode, [join(workspace, 'missing.exe')]);
      await assert.rejects(missing.done, { code: 'ENOENT' });
      await missing.waitForExit();

      const alreadyAborted = AbortSignal.abort(new Error('cancelled before launch'));
      const prestart = () => start(mode, [process.execPath, '-e', 'process.exit(8)'], { signal: alreadyAborted });
      await assert.rejects(async () => await prestart().done, /cancelled before launch/);

      const abortedResult = await abortRunning(mode);

      const { handle: started, pid } = await tree(mode);
      let empty = false;
      const range = started.waitForExit().then(() => { empty = true; });
      await setTimeout(50);
      assert.equal(empty, false, 'the root exit must be distinct from managed range exit');
      started.terminate();
      await range;
      await gone(pid);

      const worker = spawn(process.execPath, [fileURLToPath(import.meta.url), installation, candidate, report, mode],
        { windowsHide: true, stdio: ['ignore', 'pipe', 'inherit'] });
      const exit = once(worker, 'close');
      try {
        const lines = createInterface({ input: worker.stdout });
        const [row] = await once(lines, 'line', { signal: AbortSignal.timeout(5000) });
        const orphan = Number(row);
        assert.ok(Number.isSafeInteger(orphan) && orphan > 0 && alive(orphan));
        worker.kill();
        await exit;
        await gone(orphan);
      } finally {
        if (worker.exitCode === null && worker.signalCode === null) worker.kill();
      }
      cases[mode] = { unicodeCwdArgsEnvAndStdio: true, nonzeroExit: true, missingExecutable: true,
        abortBeforeStart: true, abortedResult, rootExitBeforeTree: true, terminateDescendants: true, hostExitReapsTree: true };
    }
    if (testReadOnlyAcl) {
      cases.originalReadOnlyAcl = await checkAcl(false, 'read-only');
      cases.nativeReadOnlyAcl = await checkAcl(true, 'read-only');
    }
    if (testWriteAcl) {
      cases.originalWriteAcl = await checkAcl(false, 'workspace-write');
      cases.nativeWriteAcl = await checkAcl(true, 'workspace-write');
    }
  } finally {
    await context.fiber.dispose();
  }
  assert.deepEqual(cases.native, cases.stock);
  assert.equal(launches.native, 4);
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    candidateSha256: createHash('sha256').update(await readFile(candidate)).digest('hex'), cases }, null, 2) + '\n');
}
