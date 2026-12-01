import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { appendFile, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { join, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

import { withDshHistory } from './session-history-fixture.mjs';

const [install, cli, scratch, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(report, 'pass locked DSH installation, DSHR CLI, fixture parent and report');
const require = createRequire(join(install, 'package.json'));
const locked = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-app-boot', 'dsh-cmdline', 'dsh-plugin-manager', 'dsh-hmr']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, locked);
}
const installAnchor = require.resolve('@deepseek-ai/dsh/package.json');
const boot = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
const cmdline = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-cmdline')));
const exec = promisify(execFile);
const name = 'dshr-fixture-bundle';
const entry = 'fixture-bundle-entry';
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(key.toLowerCase())));
await mkdir(scratch, { recursive: true });
const base = await mkdtemp(join(scratch, 'plugin-lifecycle-'));
const archives = new Map();
const manifests = {};
const requests = [];
let registry;
const server = createServer((req, res) => {
  requests.push(`${req.method} ${req.url}`);
  if (req.url === `/${name}`) {
    res.setHeader('content-type', 'application/json');
    return res.end(JSON.stringify({ name, 'dist-tags': { latest: '3.0.0' }, versions: manifests,
      time: Object.fromEntries(Object.keys(manifests).map(version => [version, '2024-01-01T00:00:00.000Z'])) }));
  }
  const bytes = archives.get(req.url);
  if (bytes) return res.end(bytes);
  res.writeHead(404).end();
});

async function makeBundle(version, broken = false) {
  const work = join(base, 'tarball', version);
  const pkg = join(work, 'package');
  await mkdir(pkg, { recursive: true });
  const manifest = { name, version, type: 'module', dsh: { bundle: { patch: 'cordis.patch.yml' } } };
  await writeFile(join(pkg, 'package.json'), JSON.stringify(manifest));
  await writeFile(join(pkg, 'cordis.patch.yml'), broken ? '[[invalid\n' : JSON.stringify([
    { insert: [{ id: entry, name: './entry.mjs' }] },
  ]));
  await writeFile(join(pkg, 'entry.mjs'), `
    import { appendFileSync } from 'node:fs';
    import { join } from 'node:path';
    export const inject = ['profileContext'];
    export function apply(ctx) {
      const marker = join(ctx.profileContext.dir, 'bundle-lifecycle.txt');
      appendFileSync(marker, 'open ${version}\\n');
      ctx.effect(() => () => appendFileSync(marker, 'close ${version}\\n'));
    }
  `);
  const tarball = join(work, 'bundle.tgz');
  await exec('tar.exe', ['-czf', tarball, '-C', work, 'package']);
  const bytes = await readFile(tarball);
  const url = `/${name}/-/${name}-${version}.tgz`;
  archives.set(url, bytes);
  manifests[version] = { ...manifest, dist: { tarball: new URL(url, registry).href,
    integrity: 'sha512-' + createHash('sha512').update(bytes).digest('base64') } };
}

async function init(profile) {
  const home = join(base, profile);
  const dir = join(home, 'profiles', profile);
  boot.initProfile(dir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(join(dir, 'cordis.yml'), '[]\n');
  await writeFile(join(dir, 'cordis.patch.yml'), JSON.stringify([
    { id: 'hmr', disabled: false },
    { id: 'plugin-manager', config: { registry, fallbackRegistries: [], idleTimeoutMs: 20_000 } },
  ]));
  await appendFile(join(dir, 'pnpm-workspace.yaml'), `storeDir: ${JSON.stringify(join(dir, 'store'))}\n` +
    `registry: ${registry}\nignoreScripts: true\n` +
    'verifyDepsBeforeRun: false\nfetchRetries: 0\n');
  await writeFile(join(dir, '.npmrc'), `registry=${registry}\n`);
  const noHmr = join(home, 'no-hmr.yml');
  await writeFile(noHmr, JSON.stringify([{ id: 'hmr', disabled: true }]));
  return { dir, home, profile, noHmr };
}

async function official({ dir, home, profile }, action, hmr = true) {
  const files = boot.loadProfileDirectory('dsh', dir, installAnchor);
  const profileContext = { dir, home, name: profile, cwd: home, patchPath: files.patchPath, installAnchor,
    startedBundles: files.layers.map(layer => layer.packageName), telemetryDisabledEnv: '1',
    overlays: [{ id: 'headless-runner', disabled: true }, ...(hmr ? [] : [{ id: 'hmr', disabled: true }])] };
  const resolution = await boot.createRuntimeResolution({ installAnchor, profile: files });
  const ready = new Set();
  const app = await boot.boot('dsh', join(dir, 'cordis.yml'), boot.readProfilePatches('dsh', profileContext, files), async host => {
    host.provide('profileContext', profileContext);
    cmdline.provideCmdline(host, { args: [], exit: () => assert.fail('unexpected application exit'),
      ready: { onReady(listener) { ready.add(listener); return () => ready.delete(listener); } } });
    await host.plugin(boot.PluginPackages, { resolution });
  }, pathToFileURL(installAnchor).href);
  try {
    for (const listener of ready) listener();
    await app.get('hmr')?.runExclusive(async () => {});
    assert.equal(Boolean(app.get('hmr')), hmr);
    return await action(app.pluginManager);
  } finally {
    await app.fiber.dispose();
  }
}

async function dshr({ home, profile, noHmr }, flags, status = 0, hmr = true) {
  const started = performance.now();
  const args = ['profile', '--dsh-install', install, '--dsh-home', home, '--profile', profile,
    ...(hmr ? [] : ['--patch', noHmr]), ...flags];
  let response;
  try {
    response = await exec(cli, args, { env, cwd: home, timeout: 95_000, maxBuffer: 4 * 1024 * 1024 });
    assert.equal(status, 0, response.stdout);
  } catch (error) {
    assert.equal(error.code, status, `${flags.join(' ')}\n${error.message}\n${error.stdout ?? ''}\n${error.stderr ?? ''}`);
    response = error;
  }
  const body = JSON.parse(response.stdout);
  assert.equal(body.ok, status === 0, response.stdout);
  return { ...body, ms: performance.now() - started };
}

const outcome = ({ application, changed, stage, restartReason, bundle, version, error }) =>
  ({ application, changed, stage, restartReason, bundle, version, error: error?.code });

async function lifecycle(fixture, call) {
  const results = {};
  async function change(label, action, flags, status = 0, hmr = true) {
    const started = performance.now();
    const result = await call(action, flags, status, hmr);
    results[label] = { ...(result.result ? { ...outcome(result.result) } : outcome(result)),
      from: result.from, to: result.to, step: result.step, restore: result.restore && outcome(result.restore),
      ms: result.ms ?? performance.now() - started };
    if (result.packageResult?.exitCode !== 0 && result.packageResult?.logPath) {
      console.error(await readFile(result.packageResult.logPath, 'utf8'));
    }
    return results[label];
  }
  const spec = `${name}@1.0.0`;
  const installed = await change('install', manager => manager.installBundle(spec), ['--install-bundle', spec]);
  assert.equal(installed.application, 'applied', JSON.stringify(installed));
  assert.equal(installed.version, '1.0.0');
  const manifest = join(fixture.dir, 'package.json');
  async function verifyVersion(version) {
    const reopened = await official(fixture, async manager => ({
      package: (await manager.listBundles()).find(item => item.name === name),
      plugin: (await manager.listPlugins()).find(item => item.patchId === entry),
    }));
    assert.equal(reopened.package?.version, version);
    assert.equal(reopened.package?.enabled, version ? true : undefined);
    assert.equal(reopened.plugin?.enabled, version ? true : undefined);
    assert.equal(JSON.parse(await readFile(manifest, 'utf8')).dsh.profile.bundles.includes(name), Boolean(version));
  }
  await verifyVersion('1.0.0');
  const declined = await change('equalVersion', manager => manager.updateBundle(name, '1.0.0'), ['--update-bundle', name, '1.0.0'], 1);
  assert.equal(declined.error, 'invalid-spec');
  const update = await change('update', manager => manager.updateBundle(name, '2.0.0'), ['--update-bundle', name, '2.0.0']);
  assert.deepEqual([update.application, update.from, update.to], ['applied', '1.0.0', '2.0.0']);
  await verifyVersion('2.0.0');
  const failed = await change('invalidUpgrade', manager => manager.updateBundle(name, '3.0.0'), ['--update-bundle', name, '3.0.0'], 1);
  assert.equal(failed.application, 'failed');
  assert.equal(failed.restore?.application, 'applied');
  await verifyVersion('2.0.0');
  const guarded = await change('noHmrRemoval', manager => manager.removeBundle(name), ['--remove-bundle', name], 1, false);
  assert.equal(guarded.error, 'stop-profile');
  await verifyVersion('2.0.0');
  const removed = await change('remove', manager => manager.removeBundle(name), ['--remove-bundle', name]);
  assert.equal(removed.application, 'applied');
  await verifyVersion(undefined);
  assert.equal(Object.hasOwn(JSON.parse(await readFile(manifest, 'utf8')).dependencies ?? {}, name), false);
  await assert.rejects(readFile(join(fixture.dir, 'node_modules', name, 'package.json')), { code: 'ENOENT' });
  const markers = (await readFile(join(fixture.dir, 'bundle-lifecycle.txt'), 'utf8')).trim().split('\n');
  for (const version of ['1.0.0', '2.0.0']) {
    const opened = markers.filter(event => event === `open ${version}`).length;
    assert.ok(opened > 0);
    assert.equal(markers.filter(event => event === `close ${version}`).length, opened);
  }
  assert.ok(!markers.some(event => event.endsWith('3.0.0')));
  return results;
}

async function modelLifecycle(fixture) {
  const { home, dir, profile } = fixture;
  const data = join(home, 'sessions');
  const config = join(home, 'profile.json');
  const script = join(home, 'model.json');
  const overlay = join(home, 'allow-manager.yml');
  const manifest = join(dir, 'package.json');
  const operations = [
    { action: 'install_bundle', target: `${name}@1.0.0` },
    { action: 'install_bundle', target: `${name}@1.0.0` },
    { action: 'remove_bundle', target: name },
  ];
  await writeFile(overlay, JSON.stringify([{ id: 'tool-plugin-manager', disabled: false },
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true }]));
  await writeFile(config, JSON.stringify({ dataDir: data, dshInstall: install, dshProfile: { name: profile, home, patches: [overlay] } }));
  await writeFile(script, JSON.stringify([
    ...operations.map(args => ({ calls: [{ name: 'plugin_manager', arguments: args }] })),
    { text: ['Done.'] },
  ]));
  const child = spawn(cli, ['headless', '--profile', config, '--script', script, '--json', '--allow-tool',
    'plugin_manager', '--approval-stdio', '--', 'Verify the isolated bundle.'],
  { cwd: home, env: { ...env, DSHR_BENCH_IPC: '1' }, timeout: 105_000 });
  const approvals = [];
  let sessionId;
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  createInterface({ input: child.stdout }).on('line', line => {
    const row = JSON.parse(line);
    sessionId ??= row.sessionId;
    if (row.type !== 'approval_request') return;
    const decision = approvals.length === 0 ? 'rejected' : 'allow-once';
    approvals.push(row);
    child.stdin.write(JSON.stringify({ id: row.id, decision }) + '\n');
  });
  const [status] = await once(child, 'close');
  assert.equal(status, 0, stderr);
  assert.equal(approvals.length, operations.length);
  for (const [index, approval] of approvals.entries()) {
    assert.equal(approval.tool, 'plugin_manager');
    assert.equal(relative(approval.path, await realpath(dir)), '');
    assert.deepEqual(JSON.parse(/^plugin_manager (\{.*\})\. This operation/.exec(approval.justification)[1]), operations[index]);
  }
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const results = events.filter(event => event.type === 'tool/result');
  const outcomes = events.filter(event => event.type === 'approval/decided').map(event => event.data.outcome);
  assert.deepEqual(outcomes, ['rejected', 'allowed-once', 'allowed-once']);
  assert.equal(results.length, 3);
  assert.equal(results[0].data.error?.code, 'SANDBOX_ESCALATION_REJECTED');
  const changes = results.slice(1).map(event => outcome(JSON.parse(event.data.message.content[0].text)));
  assert.deepEqual(changes.map(({ application, stage }) => [application, stage]), [['applied', 'enable'], ['applied', 'remove']]);
  assert.equal(changes[0].version, '1.0.0');
  assert.ok(!events.some(event => event.type === 'sandbox/mode' && event.data.mode === 'danger-full-access'));
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  assert.equal(workers, 2);
  assert.equal(Object.hasOwn(JSON.parse(await readFile(manifest, 'utf8')).dependencies ?? {}, name), false);
  await assert.rejects(readFile(join(dir, 'node_modules', name, 'package.json')), { code: 'ENOENT' });
  return { outcomes, workers, changes, installedThenRemoved: true, originalV4Readback: true };
}

async function main() {
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  registry = `http://127.0.0.1:${server.address().port}/`;
  await makeBundle('1.0.0');
  await makeBundle('2.0.0');
  await makeBundle('3.0.0', true);
  const reference = await init('reference');
  const expected = await lifecycle(reference, (action, _flags, _status, hmr) => official(reference, action, hmr));
  const subject = await init('candidate');
  const actual = await lifecycle(subject, (_action, flags, status, hmr) => dshr(subject, flags, status, hmr));
  for (const [key, { ms: _expectedMs, ...result }] of Object.entries(expected)) {
    const { ms: _actualMs, ...seen } = actual[key];
    assert.deepEqual(seen, result, key);
  }
  const approvedTool = await modelLifecycle(await init('headless'));
  await writeFile(report, JSON.stringify({ locked, registry: 'IPv4 loopback only', expected, actual, approvedTool,
    registryRequests: requests, officialReopenAfterEachChange: true, disposalMarkersMatched: true }, null, 2) + '\n');
}

try {
  await main();
  await rm(base, { recursive: true, force: true });
} catch (error) {
  console.error(`Fixture retained at ${base}`);
  console.error(`Loopback requests: ${JSON.stringify(requests)}`);
  throw error;
} finally {
  if (server.listening) await new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
}
