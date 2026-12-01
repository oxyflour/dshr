import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rmdir, symlink, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [installed, executable, report, sampleCount = '21'] = process.argv.slice(2);
assert.ok(installed && executable, 'pass the locked DSH installation and dshr executable');
const [installation, exe] = [installed, executable].map(path => resolve(path));
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
function load(name) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, name === 'cordis' ? '4.1.0' : version);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
}
const { Context } = await load('cordis');
const { default: Sessions, Session, SessionId } = await load('dsh-session');
const persistence = await load('dsh-session-persistence-jsonl');
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const scratch = await mkdtemp(join(parent, 'dshr-working-directory-'));
const workspace = join(scratch, '本地项目');
const nested = join(workspace, 'nested');
const side = join(workspace, 'sibling');
const outside = join(scratch, 'outside');
const transient = join(workspace, 'transient');
const data = join(scratch, 'sessions');
await Promise.all([nested, side, outside, transient].map(path => mkdir(path, { recursive: true })));
const sample = join(nested, 'sample.txt');
await writeFile(sample, 'needle from the new directory\n');
const cwd = (arguments_ = {}) => ({ name: 'working_directory', arguments: arguments_ });
const wrap = (calls) => [...calls.map(call => ({ calls: [call] })), { text: ['Directory fixture complete.'] }];
let sequence = 0;
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const flagsEnv = { ...process.env, DSHR_BENCH_IPC: '1' };
const originalDirectory = ['--working-directory-backend', 'dsh'];
async function run(id, steps, { grants = ['--allow-tool', 'working_directory', '--allow-tool', 'read'],
  root = workspace, extra = [], noInstall = false, noPath = false, status = 0, measure = false } = {}) {
  const model = join(scratch, 'model-' + ++sequence + '.json');
  await writeFile(model, JSON.stringify(steps));
  const flags = ['--data-dir', data, '--session', id, ...(!noInstall ? ['--dsh-install', installation] : [])];
  const args = ['run', ...flags, ...(root ? ['--workspace', root] : []),
    ...grants, ...extra, '--script', model, '--json', '--', 'Check working directory.'];
  const env = { ...flagsEnv };
  if (noPath) {
    for (const key of Object.keys(env)) if (key.toLowerCase() === 'path') delete env[key];
    env.Path = '';
  }
  const accounting = measure && meter;
  const now = performance.now();
  const proc = spawnSync(accounting || exe, accounting ? [exe, ...args] : args, {
    encoding: 'utf8', env, timeout: 30_000,
  });
  const elapsedMs = performance.now() - now;
  assert.ifError(proc.error);
  assert.equal(proc.status, status, proc.stderr);
  const events = proc.stdout.trim().split('\n').filter(Boolean).map(line => JSON.parse(line).event).filter(Boolean);
  const outputs = events.filter(e => e.type === 'tool/result').map(e => ({
    text: e.data.message.content[0].text, error: e.data.error ?? null,
    milliseconds: e.time - events.find(callEvent => callEvent.seq === e.sourceEventSeqs[0]).time,
  }));
  const traces = prefix => proc.stderr.split(/\r?\n/).filter(line => line.startsWith(prefix))
    .map(line => JSON.parse(line.slice(prefix.length)));
  const workers = traces('DSHR_NODE_IPC ').length;
  if (accounting) assert.equal(traces('DSHR_PROCESS_TREE ').length, 1);
  return { events, outputs, flags, elapsedMs, workers, stderr: proc.stderr, tree: traces('DSHR_PROCESS_TREE ')[0] };
}
const logical = (results) => results.map(({ text, error }) => ({ text, error }));
const noticeEvents = (events) => events.filter(e => e.type === 'user/message' && e.data.source?.kind === 'working-directory');
const changes = (events) => events.filter(e => e.type === 'working-directory/change').map(e => e.data.cwd);
const textOf = (messages) => messages.map(msg => msg.content[0].text);

async function reference(argumentsList) {
  const ctx = new Context();
  try {
    for (const [name, config] of [
      ['dsh-session'], ['dsh-session-projection'], ['dsh-fs-local', { cwd: workspace }],
      ['dsh-system-prompt', { personaPrefix: '' }], ['dsh-working-directory', { defaultDirectory: workspace }],
      ['dsh-tools'], ['dsh-tool-executor-native'], ['dsh-tool-working-directory'],
    ]) {
      const plugin = await load(name);
      await ctx.plugin(plugin.default ?? plugin, config);
    }
    const session = Session.create(SessionId('original'), [], {
      id: 'original', version: 4, createdAt: 1795924800000, cwd: workspace, isSeeded: false, delegationDepth: 0,
    }, 0);
    const detach = ctx.sessions.enter(session);
    try {
      ctx.sessions.announce(session);
      const { schemas } = ctx.tools.selectExecutor().describe(ctx.tools.definitions());
      const notices = [];
      const agent = { id: 'fixture', session, ctx, inject: message => notices.push(message) };
      const outputs = [];
      for (const [i, call] of argumentsList.entries()) {
        const start = performance.now();
        const { results: [{ result }] } = await ctx.tools.execute({
          agent, signal: new AbortController().signal,
          calls: [{ type: 'tool-call', id: String(i), name: call.name, arguments: JSON.stringify(call.arguments) }],
        });
        const milliseconds = performance.now() - start;
        outputs.push({ text: result.content[0].text, error: result.error?.info ?? null, milliseconds });
      }
      return { outputs, notices, schemas };
    } finally {
      detach();
    }
  } finally {
    await ctx.fiber.dispose();
  }
}

const calls = [cwd(), cwd({ cd: 'nested' }), cwd(), cwd({ cd: '.' }),
  cwd({ cd: 'sample.txt' }), cwd({ cd: 'missing' }), cwd({ cd: '' }), cwd({ cd: 7 }),
  cwd({ cd: null }), cwd(null), cwd([]), cwd({ unused: 'ignored' }),
  cwd({ cd: '..\\sibling' }), cwd({ cd: workspace }), cwd({ cd: 'transient' })];
const stock = await reference(calls);
const catalog = JSON.parse(await readFile(new URL('../../crates/plugin-host/src/file-tool-schemas.json', import.meta.url), 'utf8'));
assert.equal(catalog.version, version);
assert.deepEqual(stock.schemas, [catalog.working_directory]);
const steps = wrap(calls);
steps.splice(2, 0, { calls: [{ name: 'read', arguments: { file_path: 'sample.txt' } }] });
const native = await run('comparison-native', steps, { noPath: true, noInstall: true });
const mixed = await run('comparison-dsh', steps, { extra: originalDirectory });
assert.equal(native.workers, 0);
assert.equal(mixed.workers, 1);
for (const runResult of [native, mixed]) {
  assert.ok(runResult.outputs[2].text.includes('needle from the new directory'));
  assert.deepEqual(logical(runResult.outputs.filter((_output, index) => index !== 2)), logical(stock.outputs));
  assert.deepEqual(textOf(noticeEvents(runResult.events).map(e => e.data)), textOf(stock.notices));
  assert.deepEqual(changes(runResult.events), [nested, side, workspace, transient]);
  for (const notice of noticeEvents(runResult.events)) {
    const enqueue = runResult.events.find(e => e.data.inserted?.some(m => m.id === notice.data.id));
    assert.ok(enqueue && enqueue.seq < notice.seq);
    assert.equal(runResult.events[notice.seq - 1].type, 'step/start');
  }
}
await rmdir(transient);
for (const [side, first, next] of [['native', native, originalDirectory], ['dsh', mixed, ['--working-directory-backend', 'rust']]]) {
  const recovered = await run('comparison-' + side, wrap([cwd()]), { root: null, extra: next });
  assert.deepEqual(changes(recovered.events), [workspace]);
  assert.deepEqual(textOf(noticeEvents(recovered.events).map(e => e.data)),
    ['The working directory ' + JSON.stringify(transient) + ' is unavailable. The working directory is now ' + JSON.stringify(workspace) + '.']);
  const readBack = spawnSync(exe, ['history', ...recovered.flags, '--persistence', 'dsh'], { encoding: 'utf8', timeout: 20000 });
  assert.ifError(readBack.error);
  assert.equal(readBack.status, 0, readBack.stderr);
  assert.deepEqual(JSON.parse(readBack.stdout).events, [...first.events, ...recovered.events]);
}

let junctionVerified = false;
try {
  await symlink(outside, join(workspace, 'junction'), 'junction');
  junctionVerified = true;
} catch (error) {
  if (!['EPERM', 'EACCES'].includes(error.code) || process.env.DSHR_REQUIRE_TEST_JUNCTION === '1') throw error;
}
const blocked = await run('scope', wrap([
  cwd({ cd: '..\\outside' }), cwd({ cd: outside }), ...(junctionVerified ? [cwd({ cd: 'junction' })] : []),
]));
assert.ok(blocked.outputs.every(entry => entry.error?.code === 'FS_SANDBOX_DENIED'));
assert.deepEqual(changes(blocked.events), []);
const blockedDsh = await run('scope-dsh', wrap([
  cwd({ cd: '..\\outside' }), cwd({ cd: outside }), ...(junctionVerified ? [cwd({ cd: 'junction' })] : []),
]), { extra: originalDirectory });
assert.deepEqual(logical(blocked.outputs), logical(blockedDsh.outputs));
const noGrant = await run('denied', wrap([cwd({ cd: 'nested' })]), { grants: ['--fs-working-directory'] });
assert.equal(noGrant.outputs[0].error?.code, 'TOOL_DENIED');
assert.deepEqual(changes(noGrant.events), []);
const cancelled = await run('cancelled', [
  { calls: [cwd({ cd: 'nested' })], text: ['Waiting before directory dispatch.'], delay_ms: 1000 },
  { text: ['Unexpected after cancellation.'] },
], { extra: ['--cancel-after-ms', '100'], noPath: true, noInstall: true, status: 130 });
assert.deepEqual(changes(cancelled.events), []);
assert.equal(cancelled.events.findLast(({ type }) => type === 'turn/end').data.reason.kind, 'aborted');
assert.equal(cancelled.workers, 0);

async function profileWith(label, entry) {
  const patch = join(scratch, label + '.patch.yml');
  const profile = join(scratch, label + '.json');
  await writeFile(patch, JSON.stringify([{ id: 'agent-instructions', disabled: true }, entry]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: installation,
    dshProfile: { name: 'headless', home: join(scratch, 'home'), patches: [patch] } }));
  return ['--profile', profile];
}
const custom = await profileWith('custom-mount', { id: 'system-prompt', config: { personaPrefix: 'Directory fixture.' } });
const customDsh = await run('custom-dsh', wrap([cwd()]), { extra: custom });
assert.equal(customDsh.outputs[0].text, workspace);
assert.equal(customDsh.workers, 1);
const forcedNative = await run('custom-native', wrap([cwd()]), {
  extra: [...custom, '--working-directory-backend', 'rust'], status: 1,
});
assert.match(forcedNative.stderr, /custom working_directory dependencies require --working-directory-backend dsh/);
assert.equal(forcedNative.workers, 0);
const disabled = await profileWith('disabled-directory', { id: 'tool-working-directory', disabled: true });
const disabledTool = await run('disabled-tool', wrap([cwd()]), { extra: disabled, status: 1 });
assert.match(disabledTool.stderr, /tool-working-directory is disabled/);
assert.equal(disabledTool.workers, 0);

const pendingNotice = {
  id: 'stored-working-directory-notice', role: 'user', source: { kind: 'working-directory' },
  content: [{ type: 'text', text: 'A directory notice waited for this process.' }],
};
const context = new Context();
try {
  await context.plugin(Sessions);
  await context.plugin(persistence.default ?? persistence, { root: data, compression: 'zstd' });
  const writer = await context.sessionPersistence.create({
    id: 'pending', cwd: workspace, createdAt: 1795924800000, version: 4, isSeeded: false, delegationDepth: 0,
  });
  try {
    await writer.append([
      { type: 'working-directory/change', seq: 0, time: 1795924800000, data: { cwd: nested } },
      { type: 'agent/inbox/spliced', seq: 1, time: 1795924800001, data: { target: 'next-step', start: 0, inserted: [pendingNotice] } },
    ]);
  } finally {
    await writer.close();
  }
} finally {
  await context.fiber.dispose();
}
const resumed = await run('pending', wrap([cwd()]), { root: null });
assert.equal(resumed.outputs[0].text, nested);
assert.deepEqual(noticeEvents(resumed.events).map(e => e.data), [pendingNotice]);
const restarted = await run('pending', wrap([cwd()]), { root: null, extra: ['--persistence', 'dsh', ...originalDirectory] });
assert.equal(restarted.outputs[0].text, nested);
assert.deepEqual(noticeEvents(restarted.events), []);

const repeat = Array.from({ length: trials + 2 }, () => cwd());
const stockTimer = await reference(repeat);
const ownTimer = await run('resident', [{ calls: repeat }, { text: ['Timing complete.'] }]);
const dshTimer = await run('resident-dsh', [{ calls: repeat }, { text: ['Timing complete.'] }], { extra: originalDirectory });
assert.deepEqual(logical(ownTimer.outputs), logical(stockTimer.outputs));
assert.deepEqual(logical(dshTimer.outputs), logical(stockTimer.outputs));
function timings(outputs) {
  const samples = outputs.slice(2).map(output => output.milliseconds);
  const sorted = samples.toSorted((a, b) => a - b);
  return { samples, p50Ms: sorted[Math.ceil(trials * .50) - 1], p95Ms: sorted[Math.ceil(trials * .95) - 1] };
}
const cold = [];
for (let i = 0; i < 2 + trials; i++) {
  const pair = {};
  for (const variant of i % 2 ? ['dsh', 'rust'] : ['rust', 'dsh']) {
    const row = await run('cold-' + variant + '-' + i, wrap([cwd()]), {
      extra: ['--working-directory-backend', variant], measure: true,
    });
    assert.equal(row.outputs[0].text, workspace);
    assert.equal(row.workers, Number(variant === 'dsh'));
    pair[variant] = { elapsedMs: row.elapsedMs, callMs: row.outputs[0].milliseconds, workers: row.workers, tree: row.tree };
  }
  if (i >= 2) cold.push(pair);
}
const percentile = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(trials * .50) - 1], p95: sorted[Math.ceil(trials * .95) - 1] };
};
const coldSummary = Object.fromEntries(['rust', 'dsh'].map(variant => [variant,
  Object.fromEntries(['elapsedMs', 'callMs'].map(field => [field, percentile(cold.map(pair => pair[variant][field]))])),
]));
const result = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model,
  comparisons: calls.length,
  cliSha256: createHash('sha256').update(await readFile(exe)).digest('hex'),
  lockedSchemaMatchesOriginal: true, resultsAndNoticesMatch: true, nextToolUsesDirectory: true, originalReadsCommittedHistory: true,
  missingDirectoryRestored: true, deniedCallsDoNotChangeDirectory: true,
  pendingNoticeClaimedOnceAcrossProviders: true, junctionVerified, trials, warmups: 2,
  nativeWithoutNodeOrInstall: true, directoryBackendsSwitchAcrossRestarts: true, cancellationLeavesDirectoryUnchanged: true,
  customDependenciesFallBackToOriginal: true, disabledRegistrationRejected: true,
  resident: { scope: 'read-only working_directory; CLI measurements include dispatch and result commit',
    native: timings(ownTimer.outputs), mixed: timings(dshTimer.outputs), directOriginal: timings(stockTimer.outputs) },
  cold: { scope: 'Same DSHR binary with a single authorized directory query, fixed scripted model, alternating backends',
    summary: coldSummary, samples: cold },
}, null, 2) + '\n';
if (report) await writeFile(resolve(report), result);
else process.stdout.write(result);
