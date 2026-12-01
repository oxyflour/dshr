import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { arch, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, binary, report, count = '0'] = process.argv.slice(2);
assert.ok(installation && binary && report, 'pass the locked DSH installation, DSHR, and a report path');
const install = resolve(installation);
const cli = resolve(binary);
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const testNativeAcl = process.env.DSHR_TEST_NATIVE_ACL === '1';
const testDefaultAcl = process.env.DSHR_TEST_NATIVE_ACL_DEFAULT === '1';
const testWriteAcl = process.env.DSHR_TEST_NATIVE_WRITE_ACL === '1';
const testReadOnlySandbox = process.env.DSHR_TEST_NATIVE_READONLY_SANDBOX === '1';
const testNativeTool = process.env.DSHR_TEST_NATIVE_PWSH_TOOL === '1';
const testNativeWriteTool = process.env.DSHR_TEST_NATIVE_PWSH_WRITE_TOOL === '1';
if (testDefaultAcl) assert.ok(testNativeAcl, 'enable the native ACL comparison to test default selection');
if (testWriteAcl) assert.ok(testNativeAcl, 'enable the native ACL comparison to test workspace-write');
if (testReadOnlySandbox) assert.ok(testNativeAcl && testDefaultAcl && testWriteAcl, 'enable both ACL modes');
if (testNativeWriteTool) assert.ok(testWriteAcl && testDefaultAcl, 'enable the workspace-write comparison');
const require = createRequire(join(install, 'package.json'));
const upstreamVersion = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, upstreamVersion);
const root = await privateShellRoot(join(tmpdir(), 'dshr-cli-shell-'));
const workspace = join(root, 'workspace');
const subdirectory = join(workspace, '子目录');
const outside = join(root, 'outside');
const home = join(root, 'home');
const shared = join(root, 'shared');
const tempRoot = join(root, 'temp');
await Promise.all([mkdir(subdirectory, { recursive: true }), mkdir(outside), mkdir(shared), mkdir(tempRoot)]);
await exec('icacls.exe', [shared, '/grant:r', '*S-1-1-0:(OI)(CI)F']);
const patch = join(root, 'headless.patch.yml');
await writeFile(patch, JSON.stringify([{ id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true }]));
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const quote = value => "'" + value.replaceAll("'", "''") + "'";
const fixed = text => `Write-Output ${quote(text)}`;
const write = (path, value) => `Set-Content -LiteralPath ${quote(path)} -Value ${quote(value)} -NoNewline -ErrorAction Stop`;
const additionalRead = async path => {
  try { return await readFile(path, 'utf8'); } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    return undefined;
  }
};

async function run(backend, name, calls, options = {}) {
  const cwd = options.workspace ?? workspace;
  const shellTemp = options.tempRoot ?? (testWriteAcl ? tempRoot : undefined);
  const shellTool = options.shellTool ?? (options.mode === 'workspace-write' && !options.nativeWriteTool ? 'dsh' : undefined);
  const dataDir = options.dataDir ?? join(root, name + '-' + backend + '-data');
  const profile = join(root, name + '-' + backend + '.json');
  const fixture = join(root, name + '-' + backend + '-script.json');
  await writeFile(profile, JSON.stringify({ dataDir, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch, ...(options.extraPatch ? [options.extraPatch] : [])] },
    ...(options.profileFallback ? { plugins: { subprocess: 'dsh' } } : {}),
  }));
  await writeFile(fixture, JSON.stringify([...calls.map(args => ({ calls: [{ name: 'pwsh', arguments: {
    description: 'Run the isolated PowerShell fixture', ...args,
  } }] })), { text: ['Fixture completed.'] }]));
  const flags = ['run', '--profile', profile, '--workspace', cwd, '--session', 'shell-fixture',
    '--script', fixture, '--permission-mode', options.mode ?? 'read-only', '--json', '--allow-tool', 'pwsh',
    ...(backend === 'dsh' && !options.profileFallback ? ['--shell-job-backend', 'dsh'] : []),
    ...(testNativeAcl && backend === 'rust' ? ['--shell-acl-backend', 'dsh'] : []),
    ...(backend === 'force-rust' || (backend === 'acl' && !testDefaultAcl) ? ['--shell-acl-backend', 'rust'] : []),
    ...(shellTool ? ['--shell-tool-backend', shellTool] : []),
    ...(options.originalJob ? ['--shell-job-backend', 'dsh'] : []),
    ...(options.approval ? ['--approval-stdio'] : []),
    ...(options.cancel === undefined ? [] : ['--cancel-after-ms', String(options.cancel)]),
    '--', 'Run the isolated PowerShell fixture.'];
  const started = performance.now();
  const wrapper = options.measure && meter;
  const process = spawn(wrapper || cli, wrapper ? [cli, ...flags] : flags, {
    cwd, env: { ...globalThis.process.env, ...(shellTemp && { TEMP: shellTemp, TMP: options.tmpRoot ?? shellTemp }),
      DSHR_BENCH_JOB: '1', DSHR_BENCH_IPC: '1',
      ...(options.nativeWriteTool && { DSHR_BENCH_SHELL_STARTUP: '1' }),
      ...(testNativeTool && { DEEPSEEK_API_KEY: 'synthetic-only', DSH_SHELL: 'discard-this' }),
      ...((testReadOnlySandbox || testNativeTool) && { DSHR_BENCH_SHELL_STARTUP: '1' }) }, timeout: 30_000,
    stdio: [options.approval ? 'pipe' : 'ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  process.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  process.stdin?.on('error', () => {});
  const exited = once(process, 'close');
  const events = [], approvals = [];
  let protocolError;
  const lines = createInterface({ input: process.stdout });
  lines.on('line', line => {
    try {
      const record = JSON.parse(line);
      if (record.type === 'approval_request') {
        approvals.push(record);
        assert.ok(options.approval);
        process.stdin.write(JSON.stringify({ id: record.id, decision: options.approval }) + '\n');
      } else if (record.type === 'committed') events.push(record.event);
    } catch (error) { protocolError ??= error; }
  });
  const [status] = await exited;
  const elapsedMs = performance.now() - started;
  assert.ifError(protocolError);
  if (options.unsafeWorkspace) {
    assert.equal(status, 1, stderr);
    assert.match(stderr, /PowerShell workspace ACL grants ambient write access/);
    assert.doesNotMatch(stderr, /DSHR_NATIVE_JOB/);
    assert.equal(events.length, 0);
    return;
  }
  assert.equal(status, options.cancel === undefined ? 0 : 130, `${name} ${backend}\n${stderr}`);
  const results = events.filter(event => event.type === 'tool/result');
  assert.equal(results.length, calls.length);
  const launches = stderr.split(/\r?\n/).filter(line => line === 'DSHR_NATIVE_JOB').length;
  const nativeAclLaunches = stderr.split(/\r?\n/).filter(line => line === 'DSHR_NATIVE_ACL').length;
  const nativeWriteAclLaunches = stderr.split(/\r?\n/).filter(line => line === 'DSHR_NATIVE_WRITE_ACL').length;
  const nativeTools = stderr.split(/\r?\n/).filter(line => line === 'DSHR_RUST_PWSH').length;
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  const open = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_SHELL_OPEN '));
  const tree = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (wrapper) assert.ok(tree, stderr);
  let originalReadback = false;
  if (!options.measure) {
    await withDshHistory(install, dataDir, 'zstd', async store => {
      const handle = await store.open('shell-fixture', 'read');
      try {
        const saved = (await handle.read()).events;
        const persisted = saved.filter(event => event.type === 'tool/result');
        assert.deepEqual(options.dataDir ? persisted.slice(persisted.length - results.length) : persisted, results);
        originalReadback = true;
        return;
      } finally { await handle.close(); }
    });
  }
  return { elapsedMs, results, approvals, launches, nativeAclLaunches, nativeWriteAclLaunches, nativeTools, workers, originalReadback,
    ...(open && { nativeReadOnlySandbox: JSON.parse(open.slice('DSHR_SHELL_OPEN '.length)).node.nativeReadOnlySandbox }),
    ...(tree && { tree: JSON.parse(tree.slice('DSHR_PROCESS_TREE '.length)) }),
    times: results.map(result => result.time - events.find(event => event.seq === result.sourceEventSeqs[0]).time),
    audit: events.filter(event => event.type.startsWith('approval/')),
  };
}

const text = result => result.data.message.content.map(block => block.text).join('\n');
const ok = (result, marker) => {
  assert.equal(result.data.message.isError, false, text(result));
  assert.ok(text(result).includes(marker), text(result));
};
const cases = {};
const customPatch = join(root, 'custom-pwsh.patch.yml');
await writeFile(customPatch, JSON.stringify([{ id: 'pwsh-sandbox', config: { maxTimeoutMs: 10000 } }]));
for (const backend of testNativeTool ? [] : ['rust', 'dsh']) {
  const unused = await run(backend, 'unused', []);
  assert.equal(unused.workers, backend === 'rust' ? 0 : 1);
  const custom = await run(backend, 'custom-config-unused', [], { extraPatch: customPatch });
  assert.equal(custom.workers, 1);
  const sharedFile = join(shared, backend + '-shared.txt');
  await run(backend, 'shared', [{ command: write(sharedFile, 'not reached') }], { workspace: shared, unsafeWorkspace: true });
  assert.equal(await additionalRead(sharedFile), undefined);
  const readonly = join(workspace, backend + '-readonly.txt');
  const allowed = join(subdirectory, backend + '-allowed.txt');
  const blocked = join(outside, backend + '-outside.txt');
  const denied = await run(backend, 'read-only', [{ command: write(readonly, 'denied') }]);
  assert.match(text(denied.results[0]), /file access denied under read-only mode/i);
  assert.equal(await additionalRead(readonly), undefined);
  assert.equal(denied.launches, backend === 'rust' ? 1 : 0);

  const environment = await run(backend, 'environment', [{ command: 'Write-Output $env:DSH_SHELL; Write-Output $env:DSH_SESSION_ID; Write-Output $env:DSH_PROFILE; Write-Output $env:DSH_HOME' }]);
  const output = text(environment.results[0]).split('[stderr]')[0].trim().split(/\r?\n/);
  assert.deepEqual(output, ['1', 'shell-fixture', 'headless', home]);

  const scoped = await run(backend, 'scope', [
    { command: write(allowed, 'workspace') + '; ' + fixed('dshr-shell-allowed'), workdir: '子目录' },
    { command: write(blocked, 'denied') },
  ], { mode: 'workspace-write', profileFallback: backend === 'dsh' });
  ok(scoped.results[0], 'dshr-shell-allowed');
  assert.equal(scoped.results[0].data.meta.cwd, subdirectory);
  assert.equal(await additionalRead(allowed), 'workspace');
  assert.match(text(scoped.results[1]), /file access denied under workspace-write mode/i);
  assert.equal(await additionalRead(blocked), undefined);
  assert.equal(scoped.launches, backend === 'rust' ? 2 : 0);

  const approveFile = join(subdirectory, backend + '-approved.txt');
  const command = write(approveFile, 'approved') + '; ' + fixed('dshr-shell-approved');
  const escalation = { command, workdir: '子目录', sandbox_permissions: 'workspace-write',
    justification: 'Write the isolated approval fixture once.' };
  const approved = await run(backend, 'approve', [escalation, { command: write(readonly, 'denied') }], { approval: 'allow-once' });
  assert.equal(approved.approvals.length, 1);
  const [request] = approved.approvals;
  assert.equal(request.command, command);
  assert.equal(request.path, subdirectory);
  assert.equal(request.mode, 'workspace-write');
  assert.deepEqual(approved.audit.map(event => event.type), ['approval/asked', 'approval/decided']);
  assert.equal(approved.audit[1].data.outcome, 'allowed-once');
  ok(approved.results[0], 'dshr-shell-approved');
  assert.equal(await additionalRead(approveFile), 'approved');
  assert.match(text(approved.results[1]), /file access denied under read-only mode/i);
  assert.equal(await additionalRead(readonly), undefined);

  const rejected = await run(backend, 'reject', [{ ...escalation, command: write(approveFile, 'forbidden') }], { approval: 'rejected' });
  assert.equal(rejected.results[0].data.error.code, 'SANDBOX_ESCALATION_REJECTED');
  assert.equal(rejected.launches, 0);
  assert.equal(rejected.workers, backend === 'rust' ? 0 : 1);
  assert.equal(await additionalRead(approveFile), 'approved');
  const late = join(workspace, backend + '-too-late.txt');
  const delayed = 'Start-Sleep -Milliseconds 6500; ' + write(late, 'not reached');
  const expired = await run(backend, 'timeout', [{ command: delayed, timeoutMs: 1600 }], { mode: 'workspace-write' });
  assert.match(text(expired.results[0]), /timed? out|timeout/i);
  assert.equal(await additionalRead(late), undefined);
  const cancelled = await run(backend, 'cancel', [{ command: delayed }], { mode: 'workspace-write', cancel: 1900 });
  assert.equal(cancelled.results[0].data.error.code, 'TOOL_OUTCOME_UNKNOWN');
  assert.equal(await additionalRead(late), undefined);
  assert.equal(cancelled.launches, backend === 'rust' ? 1 : 0);
  const background = await run(backend, 'background', [{ command: write(late, 'not reached'), run_in_background: true }]);
  assert.equal(background.results[0].data.error.code, 'JOB_BACKGROUND_DISABLED');
  assert.equal(background.launches, 0);
  assert.equal(await additionalRead(late), undefined);
  assert.ok([denied, environment, scoped, approved, rejected, expired, cancelled, background].every(result => result.originalReadback));
  cases[backend] = { ambientWriteAclRejected: true, readOnlyDenied: true, workspaceAllowed: true, outsideDenied: true,
    managedShellEnvironment: true, approvalAllowedOnce: true, approvalRejected: true, timeout: true,
    cancel: true, backgroundDenied: true, originalReadback: true, unusedWorkers: unused.workers,
    rejectedWorkers: rejected.workers, customConfigWorkers: custom.workers };
}

if (testNativeAcl) {
  const deniedFile = join(workspace, 'candidate-denied.txt');
  const outsideFile = join(outside, 'candidate-denied.txt');
  const allowedFile = join(workspace, 'candidate-allowed.txt');
  const deniedCalls = [{ command: write(deniedFile, 'unexpected') }, { command: write(outsideFile, 'unexpected') }];
  const original = await run('rust', 'acl-compare', deniedCalls);
  const denied = await run('acl', 'acl-compare', deniedCalls);
  const carrier = result => result.results.map(event => ({ text: text(event), meta: event.data.meta }));
  assert.deepEqual(carrier(denied), carrier(original));
  assert.equal(denied.nativeAclLaunches, 2);
  assert.equal(await additionalRead(deniedFile), undefined);
  assert.equal(await additionalRead(outsideFile), undefined);

  const unused = await run('acl', 'acl-unused', []);
  assert.equal(unused.workers, 0);
  const mode = testWriteAcl ? 'workspace-write' : 'read-only';
  const custom = await run('acl', 'acl-custom', [{ command: fixed('custom') }], { mode, extraPatch: customPatch });
  assert.equal(custom.nativeAclLaunches, 0);
  assert.equal(custom.nativeWriteAclLaunches, 0);
  ok(custom.results[0], 'custom');
  const fallback = await run('acl', 'acl-original-job', [{ command: fixed('original') }], { mode, originalJob: true });
  assert.equal(fallback.launches, 0);
  assert.equal(fallback.nativeAclLaunches, 0);
  assert.equal(fallback.nativeWriteAclLaunches, 0);
  ok(fallback.results[0], 'original');

  const escalation = { command: write(allowedFile, 'approved')
    + (testReadOnlySandbox ? "; Write-Output ('TMP_SCOPE=' + $env:TEMP)" : ''), sandbox_permissions: 'workspace-write',
    justification: 'Write the isolated fixture once.' };
  const approvedCalls = [...(testReadOnlySandbox ? [{ command: fixed('read-only-prelude') }] : []), escalation, deniedCalls[0]];
  const allowed = await run('acl', 'acl-approve', approvedCalls, { approval: 'allow-once' });
  assert.equal(allowed.approvals.length, 1);
  assert.equal(allowed.launches, approvedCalls.length);
  assert.equal(allowed.nativeAclLaunches, testReadOnlySandbox ? 2 : 1);
  assert.equal(allowed.nativeWriteAclLaunches, testWriteAcl ? 1 : 0);
  assert.equal(await additionalRead(allowedFile), 'approved');
  assert.equal(await additionalRead(deniedFile), undefined);
  assert.deepEqual(allowed.results.at(-1).data.meta, denied.results[0].data.meta);
  if (testReadOnlySandbox) {
    ok(allowed.results[0], 'read-only-prelude');
    const writeTemp = text(allowed.results[1]).match(/^TMP_SCOPE=(.+)$/m)?.[1].trim();
    assert.ok(writeTemp);
    await assert.rejects(stat(writeTemp), { code: 'ENOENT' });
    assert.equal(allowed.nativeReadOnlySandbox, true);
    assert.equal(denied.nativeReadOnlySandbox, true);
    assert.equal(original.nativeReadOnlySandbox, false);
    assert.equal(custom.nativeReadOnlySandbox, false);
  }

  const delayed = `Start-Sleep -Seconds 8; ${fixed('late-output')}`;
  const expired = await run('acl', 'acl-timeout', [{ command: delayed, timeoutMs: 1600 }], { mode });
  assert.match(text(expired.results[0]), /timed? out|timeout/i);
  const markerCount = testWriteAcl ? 'nativeWriteAclLaunches' : 'nativeAclLaunches';
  assert.equal(expired[markerCount], 1);
  const cancelled = await run('acl', 'acl-cancel', [{ command: delayed }], { mode, cancel: 2200 });
  assert.equal(cancelled.results[0].data.error.code, 'TOOL_OUTCOME_UNKNOWN');
  assert.equal(cancelled[markerCount], 1);
  const dataDir = join(root, 'acl-backend-resume');
  const resumed = [];
  for (const [index, backend] of ['rust', 'acl', 'rust'].entries()) {
    const marker = `backend-resume-${index}`;
    const file = join(workspace, `${marker}.txt`);
    const command = testWriteAcl ? `${write(file, marker)}; ${fixed(marker)}` : fixed(marker);
    const result = await run(backend, marker, [{ command }], { mode, dataDir });
    assert.equal(result[markerCount], backend === 'acl' ? 1 : 0);
    if (testWriteAcl) assert.equal(await additionalRead(file), marker);
    ok(result.results[0], marker);
    resumed.push(result);
  }
  assert.ok([original, denied, custom, fallback, allowed, expired, cancelled, ...resumed]
    .every(result => result.originalReadback));
  await withDshHistory(install, dataDir, 'zstd', async store => {
    const handle = await store.open('shell-fixture', 'read');
    try {
      assert.deepEqual((await handle.read()).events.filter(event => event.type === 'tool/result'),
        resumed.flatMap(result => result.results));
    } finally { await handle.close(); }
  });
  cases.acl = { readOnlyOutcomesMatchOriginal: true, outsideWriteDenied: true, unusedWorkerAbsent: true,
    customProfileFallback: true, originalJobFallback: true, approvalReturnsToReadOnly: true,
    timeout: true, cancellation: true, sameSessionFallback: true, originalReadback: true,
    ...(testReadOnlySandbox && { readOnlyThenApprovalThenReadOnly: true, lazyWriteTempRemoved: true,
      explicitOriginalReadOnlyFallback: true }),
    ...(testDefaultAcl && { defaultSelectionWithoutFlag: true }) };
  if (testWriteAcl) {
    const scopedCalls = [
      { workdir: '子目录', command: `${write('scoped-fixture.txt', 'scoped')}; ${fixed('scoped')}` },
      { command: write(outsideFile, 'unexpected') },
      { command: `$ErrorActionPreference = 'Stop'
        if ($env:TEMP -ne $env:TMP) { throw 'mismatched temporary paths' }
        $p = Join-Path $env:TEMP 'temp-fixture.txt'
        Set-Content -LiteralPath $p 'private-temp' -NoNewline
        Write-Output ('TMP_SCOPE=' + $env:TEMP)
        $start = [System.Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME 'pwsh.exe'))
        $start.UseShellExecute = $false
        $start.RedirectStandardOutput = $true
        foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Get-Content -LiteralPath (Join-Path $env:TEMP ''temp-fixture.txt'') -ErrorAction Stop')) {
          $start.ArgumentList.Add($arg)
        }
        $child = [System.Diagnostics.Process]::Start($start)
        $child.StandardOutput.ReadToEnd()
        $child.WaitForExit()
        if ($child.ExitCode -ne 0) { throw "the child could not read private temp (exit $($child.ExitCode))" }` },
    ];
    const temps = [];
    const comparisons = [];
    const routes = [['rust', false], ['acl', false], ...(testNativeWriteTool ? [['acl', true]] : [])];
    for (const [backend, nativeWriteTool] of routes) {
      const scoped = await run(backend, nativeWriteTool ? 'native-write-scope' : 'write-acl-scope', scopedCalls, { mode, nativeWriteTool });
      assert.equal(scoped.nativeWriteAclLaunches, backend === 'acl' ? 3 : 0);
      assert.equal(scoped.nativeTools, nativeWriteTool ? 3 : 0);
      assert.equal(scoped.workers, nativeWriteTool ? 0 : 1);
      ok(scoped.results[0], 'scoped');
      assert.equal(await additionalRead(join(subdirectory, 'scoped-fixture.txt')), 'scoped');
      assert.match(text(scoped.results[1]), /file access denied under workspace-write mode/i);
      assert.equal(await additionalRead(outsideFile), undefined);
      ok(scoped.results[2], 'private-temp');
      const temp = text(scoped.results[2]).match(/^TMP_SCOPE=(.+)$/m)?.[1].trim();
      assert.ok(temp);
      await assert.rejects(stat(temp), { code: 'ENOENT' });
      temps.push(temp);
      comparisons.push(carrier(scoped).slice(0, 2));
      assert.ok(scoped.originalReadback);
    }
    assert.equal(new Set(temps).size, routes.length);
    for (const result of comparisons.slice(1)) assert.deepEqual(result, comparisons[0]);
    const defaultRun = await run('default', 'write-acl-default', [{ command: fixed('default') }], { mode });
    assert.equal(defaultRun.launches, 1);
    assert.equal(defaultRun.nativeWriteAclLaunches, testDefaultAcl ? 1 : 0);
    if (testReadOnlySandbox) assert.equal(defaultRun.nativeReadOnlySandbox, false);
    ok(defaultRun.results[0], 'default');
    const unsafeTempFile = join(workspace, 'unsafe-temp-should-not-run.txt');
    const unsafeTemp = await run('force-rust', 'write-acl-ambient-temp', [{ command: write(unsafeTempFile, 'unexpected') }],
      { mode, tempRoot: shared });
    assert.equal(unsafeTemp.nativeWriteAclLaunches, 1);
    assert.equal(unsafeTemp.results[0].data.error.code, 'SANDBOX_UNAVAILABLE');
    assert.equal(await additionalRead(unsafeTempFile), undefined);
    cases.writeAcl = { workspaceAllowed: true, outsideDenied: true, privateTempWrittenAndRemoved: true,
      pipedDescendantReadsPrivateTemp: true, separateTempAcrossRuns: true, approvalReturnsToReadOnly: true,
      timeout: true, cancellation: true, sameSessionFallback: true,
      ...(testDefaultAcl ? { defaultWriteUsesNativeAcl: true } : { defaultWriteUsesOriginalAcl: true }),
      ...(testReadOnlySandbox && { writeFirstUsesOriginalGrantProviderAtOpen: true }),
      ambientTempRootRejected: true, originalReadback: true };
    if (testNativeWriteTool) {
      const nativeOptions = { mode, nativeWriteTool: true };
      const reused = await run('acl', 'native-write-temp-reuse', [scopedCalls[2], {
        command: "Get-Content -LiteralPath (Join-Path $env:TEMP 'temp-fixture.txt') -ErrorAction Stop",
      }], nativeOptions);
      ok(reused.results[1], 'private-temp');
      const reuseTemp = text(reused.results[0]).match(/^TMP_SCOPE=(.+)$/m)?.[1].trim();
      assert.ok(reuseTemp);
      await assert.rejects(stat(reuseTemp), { code: 'ENOENT' });
      assert.equal(reused.nativeTools, 2);
      assert.equal(reused.workers, 0);
      const cancelFile = join(workspace, 'native-write-cancelled.txt');
      const privateTemps = async () => (await readdir(tempRoot)).filter(name => /^dsh-[0-9a-f]{8}-/i.test(name)).sort();
      const beforeCancel = await privateTemps();
      const cancelled = await run('acl', 'native-write-cancel', [
        { command: `Start-Sleep -Seconds 10; ${write(cancelFile, 'unexpected')}` },
      ], { ...nativeOptions, cancel: 1900 });
      assert.equal(cancelled.results[0].data.error.code, 'TOOL_OUTCOME_UNKNOWN');
      assert.equal(cancelled.nativeTools, 1);
      assert.equal(cancelled.workers, 0);
      assert.equal(await additionalRead(cancelFile), undefined);
      assert.deepEqual(await privateTemps(), beforeCancel);
      const descendant = await run('acl', 'native-write-descendant', [{
        command: "$exe = Join-Path $PSHOME 'pwsh.exe'; $child = Start-Process -FilePath $exe -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 15' -NoNewWindow -PassThru -ErrorAction Stop; Write-Output ('fixture-pid=' + $child.Id)",
      }], nativeOptions);
      const pid = Number(text(descendant.results[0]).match(/fixture-pid=(\d+)/)?.[1]);
      assert.ok(pid > 0, text(descendant.results[0]));
      assert.equal(descendant.nativeTools, 1);
      assert.equal(descendant.workers, 0);
      assert.ok(descendant.elapsedMs < 10_000);
      assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
      const overridden = await run('acl', 'native-write-override-dsh', [{ command: fixed('fallback') }],
        { ...nativeOptions, shellTool: 'dsh' });
      ok(overridden.results[0], 'fallback');
      assert.equal(overridden.nativeTools, 0);
      assert.equal(overridden.workers, 1);
      const custom = await run('acl', 'native-write-custom-profile', [{ command: fixed('custom') }],
        { ...nativeOptions, extraPatch: customPatch });
      ok(custom.results[0], 'custom');
      assert.equal(custom.nativeTools, 0);
      assert.equal(custom.workers, 1);
      const approvalFile = join(workspace, 'native-write-approved.txt');
      const approved = await run('acl', 'native-write-approval', [
        { command: write(approvalFile, 'approved'), sandbox_permissions: mode, justification: 'Update the fixture.' },
        { command: write(approvalFile, 'unexpected') },
      ], { nativeWriteTool: true, approval: 'allow-once' });
      assert.equal(approved.approvals.length, 1);
      assert.match(text(approved.results[1]), /denied under read-only mode/);
      assert.equal(await additionalRead(approvalFile), 'approved');
      assert.equal(approved.nativeTools, 2);
      assert.equal(approved.nativeWriteAclLaunches, 1);
      assert.equal(approved.nativeAclLaunches, 1);
      assert.equal(approved.workers, 0);
      const overlap = await run('acl', 'native-write-temp-overlap', [{ command: write(cancelFile, 'unexpected') }],
        { ...nativeOptions, tempRoot: workspace });
      assert.equal(overlap.results[0].data.error.code, 'SANDBOX_INVALID_TEMP_ROOT');
      assert.equal(overlap.nativeTools, 0);
      assert.equal(await additionalRead(cancelFile), undefined);
      const dataDir = join(root, 'native-write-resume');
      for (const shellTool of ['rust', 'dsh', 'rust']) {
        const resumed = await run('acl', 'native-write-resume', [{ command: fixed(shellTool) }],
          { ...nativeOptions, dataDir, shellTool });
        ok(resumed.results[0], shellTool);
        assert.equal(resumed.nativeTools, shellTool === 'rust' ? 1 : 0);
        assert.equal(resumed.workers, shellTool === 'rust' ? 0 : 1);
        assert.ok(resumed.originalReadback);
      }
      assert.ok([reused, cancelled, descendant, overridden, custom, approved, overlap].every(result => result.originalReadback));
      cases.nativeWriteTool = { zeroNodeWorker: true, workspaceAndOutsideCompared: true,
        privateTempWrittenReusedAndRemoved: true, pipedDescendantReadsPrivateTemp: true,
        originalBackendOverride: true, customProfileUsesOriginal: true, oneTimeApprovalReturnsToReadOnly: true,
        tempRootOverlapRejected: true, sameSessionFallback: true, cancellation: true,
        tempRemovedAfterCancellation: true, descendantReapedOnRootExit: true, originalReadback: true };
    }
    if (testDefaultAcl) {
      const calls = [{ command: `${write(allowedFile, 'original-temporary-root')}; ${fixed('ambient-temp')}` }];
      const fallbackOptions = { mode, tempRoot: shared, tmpRoot: tempRoot };
      const auto = await run('default', 'write-acl-ambient-fallback', calls, fallbackOptions);
      const original = await run('rust', 'write-acl-ambient-fallback', calls, fallbackOptions);
      assert.equal(auto.launches, 1);
      assert.equal(auto.nativeWriteAclLaunches, 0);
      assert.deepEqual(carrier(auto), carrier(original));
      ok(auto.results[0], 'ambient-temp');
      assert.equal(await additionalRead(allowedFile), 'original-temporary-root');
      const priority = await run('default', 'write-acl-temp-priority', [{ command: fixed('private-temp-priority') }],
        { mode, tempRoot, tmpRoot: shared });
      assert.equal(priority.nativeWriteAclLaunches, 1);
      ok(priority.results[0], 'private-temp-priority');
      const readonly = await run('default', 'write-acl-ambient-readonly', deniedCalls, { tempRoot: shared, tmpRoot: tempRoot });
      assert.equal(readonly.nativeAclLaunches, 2);
      assert.deepEqual(carrier(readonly), carrier(denied));
      assert.ok([auto, original, priority, readonly].every(result => result.originalReadback));
      Object.assign(cases.writeAcl, { defaultAmbientTempUsesOriginalAcl: true, tempPrecedesTmp: true,
        readOnlyRemainsNativeWithAmbientTemp: true });
    }
  }
}

if (testNativeTool) {
  const shellSpillOnly = join(root, 'shell-spill-only.patch.yml');
  await writeFile(shellSpillOnly, JSON.stringify([{ id: 'spill-policy', disabled: true }]));
  const denied = join(workspace, 'native-denied.txt');
  const outsideFile = join(outside, 'native-denied.txt');
  const args = [
    { command: "Write-Output '中文'; Write-Error 'fixture stderr' -ErrorAction Continue; exit 7", workdir: '子目录' },
    { command: '$null = 1' },
    { command: "Write-Output $env:DSH_SHELL; Write-Output $env:DSH_SESSION_ID; Write-Output $env:DSH_PROFILE; Write-Output $env:DSH_HOME; Write-Output $env:DSH_PROFILE_DIR; Write-Output $env:DSH_INSTALL_DIR; Write-Output $env:DSH_NODE_EXECUTABLE; Write-Output ('key-visible=' + [bool]$env:DEEPSEEK_API_KEY)" },
    { command: write(denied, 'unexpected') },
    { command: write(outsideFile, 'unexpected') },
    { command: "Write-Output ('a' * 75000)" },
    { command: 'Start-Sleep -Seconds 8; Write-Output "late output"', timeoutMs: 1200 },
  ];
  const reference = await run('default', 'native-compare-original', args, { shellTool: 'dsh', extraPatch: shellSpillOnly });
  const rust = await run('default', 'native-compare-rust', args, { shellTool: 'rust', extraPatch: shellSpillOnly });
  const comparable = result => result.results.map(event => {
    const output = text(event).replace(/\[output truncated; full output: [^\]\r\n]+\]/g, '[output truncated; full output]');
    return [
      output.length > 2000 ? { sha256: createHash('sha256').update(output).digest('hex'), length: output.length,
        end: output.slice(-250) } : output,
      event.data.meta ?? null, event.data.error ?? null, event.data.message.isError,
    ];
  });
  assert.deepEqual(comparable(rust), comparable(reference));
  assert.equal(rust.nativeTools, args.length);
  assert.equal(rust.workers, 0);
  assert.equal(reference.nativeTools, 0);
  assert.equal(reference.workers, 1);
  assert.equal(rust.results[0].data.meta.cwd, subdirectory);
  assert.match(text(rust.results[2]), /key-visible=False/i);
  assert.doesNotMatch(text(rust.results[2]), /discard-this/);
  const spillFor = event => text(event).match(/\[output truncated; full output: ([^\]\r\n]+)\]/)?.[1];
  const spill = await readFile(spillFor(rust.results[5]));
  assert.deepEqual(spill, await readFile(spillFor(reference.results[5])));
  assert.ok(spill.length > 64000);
  assert.match(text(rust.results[6]), /\[timed out after 1200ms\]/);
  assert.doesNotMatch(text(rust.results[6]), /late output/);
  assert.equal(await additionalRead(denied), undefined);
  assert.equal(await additionalRead(outsideFile), undefined);
  assert.ok(reference.originalReadback && rust.originalReadback);
  const auto = await run('default', 'native-auto', [{ command: fixed('automatic') }]);
  assert.equal(auto.nativeTools, 1);
  assert.equal(auto.workers, 0);
  ok(auto.results[0], 'automatic');

  const cancelled = await run('default', 'native-cancel', [args[6]], { shellTool: 'rust', cancel: 700 });
  assert.equal(cancelled.results[0].data.error.code, 'TOOL_OUTCOME_UNKNOWN');
  assert.equal(cancelled.nativeTools, 1);
  assert.equal(cancelled.workers, 0);

  const descendant = await run('default', 'native-descendant', [{
    command: "$exe = Join-Path $PSHOME 'pwsh.exe'; $child = Start-Process -FilePath $exe -ArgumentList '-NoProfile -Command Start-Sleep -Seconds 15' -NoNewWindow -PassThru -ErrorAction Stop; Write-Output ('fixture-pid=' + $child.Id)",
  }], { shellTool: 'rust' });
  const pid = Number(text(descendant.results[0]).match(/fixture-pid=(\d+)/)?.[1]);
  assert.ok(pid > 0, text(descendant.results[0]));
  assert.equal(descendant.nativeTools, 1);
  assert.ok(descendant.elapsedMs < 10000, 'descendant remained alive after the parent exited');
  assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });

  const custom = await run('default', 'native-custom', [{ command: fixed('custom') }], { shellTool: 'rust', extraPatch: customPatch });
  const fallback = await run('default', 'native-original-job', [{ command: fixed('fallback') }], { shellTool: 'rust', originalJob: true });
  const background = await run('default', 'native-background', [{ command: write(denied, 'no'), run_in_background: true }], { shellTool: 'rust' });
  assert.ok([custom, fallback, background].every(result => result.nativeTools === 0 && result.workers === 1));
  assert.equal(background.results[0].data.error.code, 'JOB_BACKGROUND_DISABLED');
  assert.equal(await additionalRead(denied), undefined);

  const approvedFile = join(workspace, 'native-approval.txt');
  const approved = await run('default', 'native-approved', [
    { command: write(approvedFile, 'approved'), sandbox_permissions: 'workspace-write', justification: 'Update the fixture.' },
    { command: write(denied, 'unexpected') },
  ], { shellTool: 'rust', approval: 'allow-once', tempRoot });
  assert.equal(approved.approvals.length, 1);
  assert.equal(approved.nativeTools, 2);
  assert.equal(approved.workers, 0);
  assert.equal(await additionalRead(approvedFile), 'approved');
  assert.match(text(approved.results[1]), /denied under read-only mode/);
  assert.equal(await additionalRead(denied), undefined);

  const dataDir = join(root, 'native-tool-resume');
  for (const shellTool of ['rust', 'dsh', 'rust']) {
    const result = await run('default', 'native-resume', [{ command: fixed(shellTool) }], { shellTool, dataDir });
    assert.ok(result.originalReadback);
    assert.equal(result.nativeTools, shellTool === 'rust' ? 1 : 0);
    ok(result.results[0], shellTool);
  }
  cases.nativeTool = { comparableOutputAndMeta: true, zeroNodeWorker: true, managedEnvironment: true,
    defaultReadOnlyRust: true, credentialsScrubbed: true,
    bothWriteScopesDenied: true, fullSpillMatches: true, timeout: true, cancellation: true,
    descendantReapedOnRootExit: true, customAndJobFallback: true, approvalReturnsToReadOnly: true,
    sameSessionFallback: true, originalReadback: true };
}

const samples = [];
const variants = testNativeAcl ? ['rust', 'acl'] : ['rust', 'dsh'];
for (let index = 0; trials && index < trials + 2; index++) {
  const sample = {};
  const calls = ['one', 'two', 'three', 'four'].map(marker => ({ command: fixed(marker) }));
  for (const backend of index % 2 ? variants.toReversed() : variants) {
    sample[backend] = await run(backend, `bench-${index}`, calls, { measure: true });
    sample[backend].results.forEach((result, index) => ok(result, ['one', 'two', 'three', 'four'][index]));
    assert.equal(sample[backend].launches, backend === 'dsh' ? 0 : 4);
    if (testNativeAcl) assert.equal(sample[backend].nativeAclLaunches, backend === 'acl' ? 4 : 0);
  }
  assert.deepEqual(sample.rust.results.map(text), sample[variants[1]].results.map(text));
  assert.deepEqual(sample.rust.results.map(result => result.data.meta), sample[variants[1]].results.map(result => result.data.meta));
  if (index >= 2) samples.push(Object.fromEntries(Object.entries(sample).map(([name, variant]) => [name,
    { elapsedMs: variant.elapsedMs, times: variant.times, ...(variant.tree && { tree: variant.tree }) }])));
}

const quantiles = values => {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(sorted.length * .5) - 1], p95: sorted[Math.ceil(sorted.length * .95) - 1] };
};
const summary = Object.fromEntries(trials ? variants.map(backend => {
  const selected = samples.map(sample => sample[backend]);
  return [backend, { totalMs: quantiles(selected.map(variant => variant.elapsedMs)),
    firstToolMs: quantiles(selected.map(variant => variant.times[0])),
    laterToolMs: quantiles(selected.flatMap(variant => variant.times.slice(1))),
    ...(meter && { peakCommitBytes: quantiles(selected.map(variant => variant.tree.peakCommitBytes)) }) }];
}) : []);
await writeFile(resolve(report), JSON.stringify({ upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, arch: arch(), windowsBuild: release(),
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), trials, cases, summary, samples }, null, 2) + '\n');
