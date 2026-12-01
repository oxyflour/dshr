import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
const typertPackages = ['dsh-typert-registry', 'dsh-typert-loader', 'dsh-api-gateway', 'dsh-api-remote-access'];
const managementPackages = ['dsh-plugin-manager', 'dsh-plugin-package-inventory-deepseek'];
for (const pkg of ['dsh', 'dsh-app-boot', 'dsh-base', 'dsh-headless', 'dsh-cmdline', 'dsh-hmr',
  ...typertPackages, ...managementPackages]) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const installAnchor = require.resolve('@deepseek-ai/dsh/package.json');
const boot = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
const cmdline = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-cmdline')));
const home = await mkdtemp(join(tmpdir(), 'dshr-plugin-manager-interop-'));
const name = 'plugin-fixture';
const dir = join(home, 'profiles', name);
const manifest = join(dir, 'package.json');
const root = join(dir, 'cordis.yml');
const patch = join(dir, 'cordis.patch.yml');
const marker = join(home, 'lifecycle.txt');
const bundle = 'dshr-local-probe';
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
const exec = promisify(execFile);

async function cliAdmin(flags, expected = 0, includeLogs = false) {
  let result;
  let status = 0;
  try {
    result = await exec(cli, ['profile', '--dsh-install', install, '--dsh-home', home, '--profile', name, ...flags],
      { cwd: home, env, timeout: 40_000, maxBuffer: 4 * 1024 * 1024 });
  } catch (error) {
    assert.equal(error.code, 1, error.message);
    result = error;
    status = error.code;
  }
  assert.equal(status, expected, result.stdout + result.stderr);
  const response = JSON.parse(result.stdout);
  return includeLogs ? { ...response, diagnostics: result.stderr } : response;
}

async function official(action) {
  const profile = boot.loadProfileDirectory('dsh', dir, installAnchor);
  const context = { dir, name, home, cwd: home, patchPath: patch, installAnchor,
    startedBundles: profile.layers.map(layer => layer.packageName), telemetryDisabledEnv: '1',
    overlays: [{ id: 'headless-runner', disabled: true }] };
  const resolution = await boot.createRuntimeResolution({ installAnchor, profile });
  const app = await boot.boot('dsh', root, boot.readProfilePatches('dsh', context, profile), async host => {
    host.provide('profileContext', context);
    cmdline.provideCmdline(host, { args: [], exit: () => { assert.fail('unexpected application exit'); } });
    await host.plugin(boot.PluginPackages, { resolution });
  }, pathToFileURL(installAnchor).href);
  try {
    return await action(app.pluginManager);
  } finally {
    await app.fiber.dispose();
  }
}

const stablePlugins = entries => entries.map(({ entryId, patchId, moduleName, enabled, readOnlyReason }) =>
  ({ entryId, patchId, moduleName, enabled, readOnlyReason })).sort((a, b) => a.entryId.localeCompare(b.entryId));
const stableBundles = entries => entries.map(({ name, enabled, installed, availability }) =>
  ({ name, enabled, installed, availability })).sort((a, b) => a.name.localeCompare(b.name));

try {
  process.env.DSH_HOME = home;
  delete process.env.DEEPSEEK_API_KEY;
  delete process.env.DSH_PERMISSION_MODE;
  boot.initProfile(dir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(root, '[]\n');
  const probe = `
    import { appendFileSync } from 'node:fs';
    export const inject = ['timer'];
    export async function apply(ctx) {
      const mark = value => appendFileSync(${JSON.stringify(marker)}, value + '\\n');
      mark('open');
      ctx.effect(() => () => mark('close'));
      ctx.timeout(() => mark('outlived-worker'), 45000);
      await new Promise(resolve => ctx.timeout(() => { mark('tick'); resolve(); }, 10));
    }
  `;
  await writeFile(join(dir, 'probe.mjs'), probe);
  await writeFile(patch, JSON.stringify([{ insert: [{ id: 'probe', name: './probe.mjs' }] }]));

  const packageDir = join(dir, 'node_modules', bundle);
  await mkdir(packageDir, { recursive: true });
  await writeFile(join(packageDir, 'package.json'), JSON.stringify({ name: bundle, version: '1.0.0', type: 'module',
    dsh: { bundle: { patch: 'cordis.patch.yml' } } }));
  await writeFile(join(packageDir, 'cordis.patch.yml'), JSON.stringify([{ insert: [{ id: 'bundle-probe', name: './entry.mjs' }] }]));
  await writeFile(join(packageDir, 'entry.mjs'), 'export function apply() {}\n');
  const selected = JSON.parse(await readFile(manifest, 'utf8'));
  await writeFile(manifest, JSON.stringify({ ...selected, dependencies: { ...selected.dependencies, [bundle]: '1.0.0' } }));

  const before = await readFile(patch, 'utf8');
  const { plugins } = await cliAdmin(['--plugins']);
  const { bundles } = await cliAdmin(['--bundles']);
  assert.equal(await readFile(patch, 'utf8'), before);
  const reference = await official(async manager => ({ plugins: await manager.listPlugins(), bundles: await manager.listBundles() }));
  assert.deepEqual(stablePlugins(plugins), stablePlugins(reference.plugins));
  assert.deepEqual(stableBundles(bundles), stableBundles(reference.bundles));
  const timer = plugins.find(entry => entry.moduleName === '@deepseek-ai/cordis-plugin-timer');
  assert.equal(timer.readOnlyReason, 'management-required');
  const protectedResult = await cliAdmin(['--set-plugin', timer.entryId, 'disabled'], 1);
  assert.equal(protectedResult.error.code, 'management-required');
  assert.equal((await cliAdmin(['--set-plugin', 'missing-entry', 'enabled'], 1)).error.code, 'unknown-plugin');
  assert.equal(await readFile(patch, 'utf8'), before);

  const entry = plugins.find(entry => entry.patchId === 'probe');
  assert.equal(entry.enabled, true);
  const disable = await cliAdmin(['--set-plugin', entry.entryId, 'disabled']);
  assert.equal(disable.application, 'restart-required');
  assert.equal(disable.restartReason, 'no-hmr');
  const restored = await official(async manager => {
    assert.equal((await manager.listPlugins()).find(row => row.entryId === entry.entryId).enabled, false);
    return manager.setPluginEnabled(entry.entryId, true);
  });
  assert.equal(restored.application, 'restart-required');
  assert.equal((await cliAdmin(['--plugins'])).plugins.find(row => row.entryId === entry.entryId).enabled, true);

  assert.equal(bundles.find(item => item.name === bundle).enabled, false);
  assert.equal((await cliAdmin(['--set-bundle', bundle, 'enabled'])).application, 'restart-required');
  const enabledBundle = await official(async manager => ({
    bundle: (await manager.listBundles()).find(item => item.name === bundle),
    plugin: (await manager.listPlugins()).find(row => row.patchId === 'bundle-probe'),
  }));
  assert.equal(enabledBundle.bundle.enabled, true);
  assert.equal(enabledBundle.plugin.enabled, true);
  assert.equal((await cliAdmin(['--set-bundle', bundle, 'disabled'])).application, 'restart-required');
  const reopened = (await cliAdmin(['--bundles'])).bundles.find(item => item.name === bundle);
  assert.equal(reopened.enabled, false);
  assert.equal(reopened.installed, true);

  const overlay = join(home, 'hmr.yml');
  const overlayArgs = ['--patch', overlay];
  await writeFile(overlay, JSON.stringify([{ id: 'hmr', disabled: false }]));
  const hmrDisable = await cliAdmin([...overlayArgs, '--set-plugin', entry.entryId, 'disabled']);
  assert.equal(hmrDisable.application, 'applied', JSON.stringify(hmrDisable));
  await writeFile(overlay, JSON.stringify([{ id: 'hmr', disabled: false }, { id: 'probe', disabled: true }]));
  const shadowed = await cliAdmin([...overlayArgs, '--set-plugin', entry.entryId, 'enabled']);
  assert.equal(shadowed.application, 'overridden', JSON.stringify(shadowed));
  assert.equal((await cliAdmin([...overlayArgs, '--plugins'])).plugins.find(row => row.entryId === entry.entryId).enabled, false);
  const lifecycle = (await readFile(marker, 'utf8')).trim().split(/\r?\n/);
  assert.ok(lifecycle.includes('tick'));
  assert.ok(!lifecycle.includes('outlived-worker'));
  assert.equal(lifecycle.filter(event => event === 'open').length, lifecycle.filter(event => event === 'close').length);

  const typertTrace = join(home, 'typert.txt');
  await writeFile(join(dir, 'typert-probe.mjs'), `
    import assert from 'node:assert/strict';
    import { appendFile } from 'node:fs/promises';
    import { createRequire } from 'node:module';
    import { setTimeout as delay } from 'node:timers/promises';

    const { z } = createRequire(${JSON.stringify(installAnchor)})('zod');
    const trace = ${JSON.stringify(typertTrace)};
    export const inject = ['typert', 'typertGateway', 'remoteAccess', 'pluginManager'];
    export async function apply(ctx) {
      const { typert, typertGateway, pluginManager } = ctx;
      const manager = '@deepseek-ai/dsh-plugin-manager';
      const endpoint = 'pluginManager/listVersionExemptions';
      for (let attempt = 0; typert.local.get(endpoint) === undefined && attempt < 200; attempt++) await delay(5);
      assert.ok(typert.getPackage(manager, 'host').model.services.some(service => service.key === 'pluginManager'));
      assert.equal(typert.local.get(endpoint).service, 'pluginManager');

      const owner = { id: 'owner-fixture', ctx, principal: { kind: 'owner' },
        signal: new AbortController().signal, interactions: 'none', dispose: async () => {} };
      const request = { namespace: 'pluginManager', method: 'listVersionExemptions', args: {}, peer: owner };
      assert.deepEqual(await typertGateway.invoke(request), pluginManager.listVersionExemptions());
      await assert.rejects(typertGateway.invoke({ ...request, args: { unexpected: true } }), { code: 'gateway/arguments-invalid' });
      const guest = { ...owner, id: 'guest-fixture', principal: { kind: 'fixture-guest' } };
      await assert.rejects(typertGateway.invoke({ ...request, peer: guest }), { code: 'remote-access/denied' });
      const controller = new AbortController();
      const stream = await typertGateway.stream({ namespace: 'remoteAccess', method: 'follow',
        args: {}, peer: owner, signal: controller.signal });
      const iterator = stream[Symbol.asyncIterator]();
      assert.deepEqual(await iterator.next(), { done: false, value: { type: 'baseline', owner: true } });
      controller.abort();
      await assert.rejects(iterator.next(), { code: 'gateway/cancelled' });

      const key = 'dshr-typert-fixture#Payload';
      const dispose = typert.register({ package: 'dshr-typert-fixture', face: 'host', invocations: [],
        schemas: [{ name: 'Payload', create: () => z.object({ text: z.string() }) }],
        model: { services: [], events: [], objects: [] } });
      try {
        const schema = typert.toJSONSchema(key);
        assert.equal(schema.properties.text.type, 'string');
        assert.deepEqual(schema.required, ['text']);
      } finally {
        await dispose();
      }
      assert.equal(typert.get(key), undefined);
      assert.equal(typert.getPackage('dshr-typert-fixture', 'host'), undefined);
      await appendFile(trace, JSON.stringify({ autoDiscoveredManagerHostManifest: true, schemaRegisterAndRelease: true,
        ownerRpcMatchesService: true, unexpectedArgumentsRejected: true, guestDenied: true,
        ownerAccessStreamCancelled: true }) + '\\n');
      ctx.effect(() => () => appendFile(trace, 'unloaded\\n'));
    }
  `);
  const patchWithProbe = JSON.parse(await readFile(patch, 'utf8'));
  patchWithProbe.push({ insert: [{ id: 'typert-probe', name: './typert-probe.mjs' }] });
  await writeFile(patch, JSON.stringify(patchWithProbe));
  await cliAdmin(['--plugins']);
  const packagedTypert = (await readFile(typertTrace, 'utf8')).trim().split(/\r?\n/);
  assert.equal(packagedTypert.length, 2);
  assert.equal(packagedTypert[1], 'unloaded');
  await official(async manager => {
    assert.ok((await manager.listPlugins()).some(row => row.patchId === 'typert-probe'));
  });
  const allTypert = (await readFile(typertTrace, 'utf8')).trim().split(/\r?\n/);
  assert.deepEqual(allTypert.slice(2), packagedTypert);

  const managementTrace = join(home, 'management.txt');
  const fixtureModule = await readFile(new URL('./management-surface-fixture.mjs', import.meta.url), 'utf8');
  await writeFile(join(dir, 'management.mjs'), fixtureModule);
  for (const [folder, packageName] of [['inventory', 'dshr-inventory-fixture'],
    ['inactive-inventory', 'dshr-inactive-inventory-fixture']]) {
    await mkdir(join(dir, folder));
    await writeFile(join(dir, folder, 'package.json'), JSON.stringify({ name: packageName, version: '1.2.3' }));
    await writeFile(join(dir, folder, 'one.mjs'), 'export function apply() {}\n');
    await writeFile(join(dir, folder, 'two.mjs'), 'export function apply() {}\n');
  }

  const management = {};
  for (const [label, enabled] of [['enabled', true], ['disabled', false]]) {
    await writeFile(managementTrace, '');
    const profile = JSON.stringify([
      { id: 'tool-plugin-manager', disabled: !enabled },
      ...(enabled ? [] : [{ id: 'plugin-package-inventory-deepseek', config: { enabled: false } }]),
      { insert: [
        { id: 'inventory-owner', name: './inventory/one.mjs' },
        { id: 'inventory-duplicate', name: './inventory/two.mjs' },
        { id: 'inventory-disabled', name: './inactive-inventory/one.mjs', disabled: true },
        { id: 'management-probe', name: './management.mjs', config: { enabled, trace: managementTrace } },
      ] },
    ]);
    await writeFile(patch, profile);
    const { plugins: configured, diagnostics } = await cliAdmin(['--plugins'], 0, true);
    assert.equal(configured.find(row => row.patchId === 'tool-plugin-manager').enabled, enabled);
    assert.equal(await readFile(patch, 'utf8'), profile);
    const packaged = (await readFile(managementTrace, 'utf8')).trim().split(/\r?\n/);
    assert.equal(packaged.filter(Boolean).length, enabled ? 2 : 1, diagnostics);
    if (enabled) assert.equal(packaged[1], 'unloaded');
    await official(async manager => {
      assert.equal((await manager.listPlugins()).find(row => row.patchId === 'tool-plugin-manager').enabled, enabled);
    });
    assert.equal(await readFile(patch, 'utf8'), profile);
    const reference = (await readFile(managementTrace, 'utf8')).trim().split(/\r?\n/);
    assert.deepEqual(reference.slice(packaged.length), packaged);
    management[label] = JSON.parse(packaged[0]);
  }
  const headlessData = join(home, 'headless-data');
  await assert.rejects(exec(cli, ['headless', '--data-dir', headlessData, '--workspace', home,
    '--allow-tool', 'plugin_manager', '--', 'Local fixture.'], { cwd: home, env, timeout: 10_000 }),
  error => error.code === 1 && error.stderr.includes('plugin_manager requires an explicit initialized DSH profile'));

  const evidence = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    timerPackageVersion: require('@deepseek-ai/cordis-plugin-timer/package.json').version,
    scenarios: ['official-plugin-and-bundle-list-parity', 'protected-and-unknown-entry',
      'default-restart-and-two-way-profile-readback', 'local-bundle-toggle-retains-installation',
      'explicit-hmr-applies-and-higher-layer-overrides', 'timer-fired-and-released-with-worker'],
    typert: { packages: Object.fromEntries(typertPackages.map(name => [name, version])),
      identicalOfficialAndWorkerChecks: true, fixtureUnloadedByBoth: true, ...JSON.parse(packagedTypert[0]) },
    managementSurface: { packages: Object.fromEntries(managementPackages.map(name => [name, version])),
      scope: 'profile-admin-worker', identicalOfficialAndWorkerChecks: true, headlessDispatchWithoutProfileRejected: true,
      ...management },
    fixtureActivations: lifecycle.filter(event => event === 'open').length,
  };
  await writeFile(report, JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence));
} finally {
  assert.equal(dirname(home), resolve(tmpdir()));
  assert.ok(basename(home).startsWith('dshr-plugin-manager-interop-'));
  await rm(home, { recursive: true, force: true });
}
