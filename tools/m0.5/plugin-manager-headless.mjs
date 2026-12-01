import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, realpath, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(report, 'pass the locked DSH installation, CLI and output report');
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh-app-boot', 'dsh-plugin-manager']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const { initProfile } = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(base, { recursive: true });
const root = await mkdtemp(join(base, 'dshr-manager-headless-'));
const home = join(root, 'home');
const workspace = join(root, 'workspace');
const name = 'headless';
const directory = join(home, 'profiles', name);
await mkdir(workspace);
initProfile(directory, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
const config = join(root, 'profile.json');
const data = join(root, 'sessions');
const patch = join(directory, 'cordis.patch.yml');
const overlay = join(root, 'allow.patch.yml');
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(key.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(home, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });
await writeFile(join(directory, 'cordis.yml'), '[]\n');
await writeFile(join(directory, 'probe.mjs'), 'export function apply() {}\n');
await writeFile(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
  { insert: [{ id: 'probe', name: './probe.mjs' }] },
]));
await writeFile(overlay, JSON.stringify([{ id: 'tool-plugin-manager', disabled: false }]));
await writeFile(config, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name, home, patches: [overlay] } }));

const exec = promisify(execFile);
async function plugins() {
  const { stdout } = await exec(cli, ['profile', '--dsh-install', install, '--dsh-home', home,
    '--profile', name, '--patch', overlay, '--plugins'], { cwd: workspace, env, timeout: 45_000 });
  return JSON.parse(stdout).plugins;
}

const probe = (await plugins()).find(row => row.patchId === 'probe');
assert.equal(probe.enabled, true);
const originalPatch = await readFile(patch, 'utf8');
const disable = { action: 'set_plugin', target: probe.entryId, enabled: false };
const enable = { ...disable, enabled: true };
const list = { action: 'list_plugins', limit: 2 };

async function run(label, calls, { grant = true, decisions, never = false, cancel = false, oldEntry = false } = {}) {
  const script = join(root, label + '.script.json');
  await writeFile(script, JSON.stringify([
    ...(calls.length ? [{ calls: calls.map(arguments_ => ({ name: 'plugin_manager', arguments: arguments_ })) }] : []),
    { text: ['Synthetic round finished.'] },
  ]));
  const args = [oldEntry ? 'run' : 'headless', '--profile', config, '--script', script, '--json'];
  if (oldEntry) args.push('--session', label);
  if (grant) args.push('--allow-tool', 'plugin_manager');
  if (never) args.push('--approval-policy', 'never');
  if (decisions) args.push('--approval-stdio');
  if (cancel) args.push('--cancel-after-ms', '800');
  args.push('--', 'Run the isolated profile fixture.');
  const started = performance.now();
  const child = spawn(cli, args, { cwd: workspace, env, timeout: 55_000, stdio: ['pipe', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const rows = [];
  const pending = [];
  const lines = createInterface({ input: child.stdout });
  lines.on('line', line => {
    const row = JSON.parse(line);
    rows.push(row);
    if (row.type === 'approval_request') {
      const decision = decisions?.[pending.length];
      pending.push(row);
      if (decision !== undefined) child.stdin.write(JSON.stringify({ id: row.id, decision }) + '\n');
    }
  });
  const [status] = await once(child, 'close');
  const ms = performance.now() - started;
  assert.equal(status, cancel ? 1 : 0, `${label} in ${root}\n${stderr}\n${JSON.stringify(rows.slice(-3))}`);
  const sessionId = oldEntry ? label : rows[0].sessionId;
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  for (const [index, request] of pending.entries()) {
    assert.equal(request.tool, 'plugin_manager');
    assert.equal(relative(request.path, await realpath(directory)), '');
    assert.equal(request.mode, 'danger-full-access');
    const operation = /^plugin_manager (\{.*\})\. This operation/.exec(request.justification)?.[1];
    assert.deepEqual(JSON.parse(operation), calls[index]);
  }
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const asked = events.filter(event => event.type === 'approval/asked');
  const resolved = events.filter(event => event.type === 'approval/decided');
  const results = events.filter(event => event.type === 'tool/result');
  assert.equal(resolved.length, asked.length);
  for (const [index, event] of asked.entries()) {
    assert.equal(resolved[index].data.id, event.data.id);
    assert.equal(results[index].data.message.toolCallId, event.data.callId);
    assert.ok(event.seq < resolved[index].seq && resolved[index].seq < results[index].seq);
  }
  assert.ok(!events.some(event => event.type === 'sandbox/mode' && event.data.mode === 'danger-full-access'));
  return { results, pending, outcomes: resolved.map(event => event.data.outcome), workers, ms };
}

const resultCode = result => result.data.error?.code;
const resultJson = result => JSON.parse(result.data.message.content[0].text);
const denied = await run('denied', [disable], { never: true });
assert.equal(resultCode(denied.results[0]), 'SANDBOX_ESCALATION_REJECTED');
assert.deepEqual(denied.outcomes, ['rejected']);
assert.equal(denied.workers, 0);
const unavailable = await run('unavailable', [disable]);
assert.equal(resultCode(unavailable.results[0]), 'SANDBOX_ESCALATION_UNAVAILABLE');
assert.deepEqual(unavailable.outcomes, ['unavailable']);
assert.equal(unavailable.workers, 0);
const unauthorized = await run('unauthorized', [disable], { grant: false });
assert.equal(resultCode(unauthorized.results[0]), 'TOOL_NOT_FOUND');
assert.deepEqual(unauthorized.outcomes, []);
assert.equal(unauthorized.workers, 0);
const cancelled = await run('cancelled', [disable], { decisions: [], cancel: true });
assert.equal(cancelled.pending.length, 1);
assert.deepEqual(cancelled.outcomes, ['cancelled']);
assert.equal(cancelled.workers, 0);
assert.equal(await readFile(patch, 'utf8'), originalPatch);

const listing = await run('listing', [list], { decisions: ['allow-once'], oldEntry: true });
const page = resultJson(listing.results[0]);
const originalList = await plugins();
assert.deepEqual(page.entries.map(row => row.entryId), originalList.slice(0, 2).map(row => row.entryId));
assert.equal(page.total, originalList.length);
assert.equal(page.nextOffset, 2);
assert.equal(listing.workers, 1);

const mutation = await run('mutation', [disable, enable], { decisions: ['allow-once', 'rejected'] });
assert.deepEqual(mutation.outcomes, ['allowed-once', 'rejected']);
assert.equal(mutation.pending.length, 2);
assert.notEqual(mutation.pending[0].id, mutation.pending[1].id);
assert.equal(mutation.workers, 1);
assert.equal(resultJson(mutation.results[0]).application, 'restart-required');
assert.equal(resultCode(mutation.results[1]), 'SANDBOX_ESCALATION_REJECTED');
assert.equal((await plugins()).find(row => row.entryId === probe.entryId).enabled, false);

const quiet = [];
for (let index = 0; index < 7; index++) {
  const sample = {};
  for (const grant of index % 2 ? [true, false] : [false, true]) {
    const result = await run(`quiet-${index}-${grant}`, [], { grant });
    assert.equal(result.workers, 0);
    assert.deepEqual(result.outcomes, []);
    sample[grant ? 'allowed' : 'unlisted'] = result.ms;
  }
  if (index >= 2) quiet.push(sample);
}
const evidence = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
  originalListPagination: true, modelDispatchAndOriginalV4Readback: true, deniedAndCancelledNoWorkerOrChanges: true,
  approvalOnceOnly: true, persistedToggleAfterReopen: true, profileScopeInApproval: true,
  workerCountForOneApprovedCall: mutation.workers, approvedListingMs: listing.ms, approvedThenDeniedMs: mutation.ms,
  quietLaunchesWithZeroWorkers: true, quietWarmups: 2, quietSamples: quiet };
await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
