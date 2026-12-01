import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
const packages = ['dsh-agent-team', 'dsh-tool-agent-team', 'dsh-tool-subagent-control', 'dsh-ptc-runtime-node',
  'dsh-workflow-ptc', 'dsh-tool-workflow', 'dsh-tool-executor-ptc'];
for (const pkg of ['dsh', 'dsh-app-boot', 'dsh-cmdline', ...packages]) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const installAnchor = require.resolve('@deepseek-ai/dsh/package.json');
const boot = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
const cmdline = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-cmdline')));
const fixture = await readFile(new URL('./team-workflow-fixture.mjs', import.meta.url), 'utf8');
const tempRoot = await mkdtemp(join(tmpdir(), 'dshr-team-workflow-'));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
env.DSH_TELEMETRY_DISABLED = '1';
delete process.env.DEEPSEEK_API_KEY;
process.env.DSH_TELEMETRY_DISABLED = '1';

async function inspect(engine) {
  const home = join(tempRoot, engine), name = 'workflow-fixture';
  const dir = join(home, 'profiles', name), patch = join(dir, 'cordis.patch.yml');
  const root = join(dir, 'cordis.yml'), workspace = join(home, 'workspace'), data = join(home, 'sessions'), trace = join(home, 'trace.txt');
  await mkdir(workspace, { recursive: true });
  boot.initProfile(dir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(root, '[]\n');
  await writeFile(join(dir, 'fixture.mjs'), fixture);
  process.env.DSH_HOME = home;
  for (const reopen of [false, true]) {
    await writeFile(patch, JSON.stringify([
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
      { id: 'sandbox-policy', config: { mode: 'workspace-write', workspaceRoot: workspace } },
      ...['llm-deepseek', 'llm-deepseek-account', 'llm-pi-ai', 'agent-default-model', 'session-title-llm', 'agent-instructions']
        .map(id => ({ id, disabled: true })),
      { id: 'tool-executor-native', disabled: reopen }, { id: 'tool-executor-ptc', disabled: !reopen },
      { insert: [{ id: 'fixture', name: './fixture.mjs', config: { trace, workspace, installAnchor, reopen } }] },
    ]));
    if (engine === 'packaged') {
      const { stdout, stderr } = await exec(cli, ['profile', '--dsh-install', install, '--dsh-home', home, '--profile', name, '--plugins'],
        { cwd: workspace, env, timeout: 60_000, maxBuffer: 4 * 1024 * 1024 });
      assert.equal(JSON.parse(stdout).ok, true, stderr);
    } else {
      const profile = boot.loadProfileDirectory('dsh', dir, installAnchor);
      const profileContext = { dir, name, home, cwd: workspace, patchPath: patch, installAnchor,
        startedBundles: profile.layers.map(layer => layer.packageName), telemetryDisabledEnv: '1',
        overlays: [{ id: 'headless-runner', disabled: true }] };
      const resolution = await boot.createRuntimeResolution({ installAnchor, profile });
      const context = await boot.boot('dsh', root, boot.readProfilePatches('dsh', profileContext, profile), async host => {
        host.provide('profileContext', profileContext);
        cmdline.provideCmdline(host, { args: [], exit: () => assert.fail('unexpected application exit') });
        await host.plugin(boot.PluginPackages, { resolution });
      }, pathToFileURL(installAnchor).href);
      await context.fiber.dispose();
    }
    const lines = (await readFile(trace, 'utf8')).trim().split(/\r?\n/);
    assert.equal(lines.length, reopen ? 4 : 2, lines.join('\n'));
    assert.equal(lines.at(-1), 'unloaded');
  }
  const id = 'session-team-workflow-fixture';
  const history = () => withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; }
    finally { await handle.close(); }
  });
  const prior = await history();
  const entries = prior.map(event => event.type);
  assert.equal(entries.filter(type => type === 'team/mode').length, 1);
  const workflowEvents = ['tool-workflow/run-start', 'tool-workflow/agent-start', 'tool-workflow/agent-end', 'tool-workflow/run-end'];
  assert.deepEqual(entries.filter(type => workflowEvents.includes(type)), workflowEvents);
  assert.deepEqual(entries.filter(type => ['tool/ptc-dispatch-start', 'tool/ptc-dispatch'].includes(type)),
    ['tool/ptc-dispatch-start', 'tool/ptc-dispatch']);
  const flags = ['--data-dir', data, '--workspace', workspace, '--session', id];
  const options = { cwd: workspace, env, timeout: 15_000, maxBuffer: 4 * 1024 * 1024 };
  const rustHistory = await exec(cli, ['history', ...flags], options);
  assert.deepEqual(JSON.parse(rustHistory.stdout).events, JSON.parse(JSON.stringify(prior)));
  const script = join(home, 'rust-continuation.json');
  const continuation = 'Fixture continued from the original PTC and workflow history.';
  await writeFile(script, JSON.stringify([{ text: [continuation] }]));
  const result = await exec(cli, ['run', ...flags, '--script', script, '--', 'Continue the fixture in Rust.'], options);
  assert.equal(result.stdout.trim(), continuation);
  const resumed = await history();
  assert.deepEqual(resumed.slice(0, prior.length), prior);
  assert.ok(resumed.slice(prior.length).some(event =>
    event.type === 'assistant/message' && JSON.stringify(event.data).includes(continuation)));
  const [opened, , reopened] = (await readFile(trace, 'utf8')).trim().split(/\r?\n/);
  return { ...JSON.parse(opened), ...JSON.parse(reopened), workflowAndTeamEventsReadBack: true,
    rustContinuedOriginalHistoryAndOriginalReadBack: true };
}

try {
  const packaged = await inspect('packaged');
  const official = await inspect('official');
  assert.deepEqual(packaged, official);
  const proof = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    packages, scope: 'profile-admin-worker', scriptedModelNoExternalRequests: true,
    identicalOfficialAndWorkerChecks: true, results: packaged };
  await writeFile(report, JSON.stringify(proof, null, 2) + '\n');
  console.log(JSON.stringify(proof));
} finally {
  assert.equal(dirname(tempRoot), resolve(tmpdir()));
  assert.ok(basename(tempRoot).startsWith('dshr-team-workflow-'));
  await rm(tempRoot, { recursive: true, force: true });
}
