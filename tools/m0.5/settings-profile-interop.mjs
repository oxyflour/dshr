import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report, 'expected DSH installation, DSHR executable, and report path');
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
const installAnchor = require.resolve('@deepseek-ai/dsh/package.json');
for (const pkg of ['dsh', 'dsh-app-boot', 'dsh-base', 'dsh-headless', 'dsh-cmdline', 'dsh-settings', 'dsh-config-editor']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const boot = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
const cmdline = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-cmdline')));
const exec = promisify(execFile);
const home = await mkdtemp(join(tmpdir(), 'dshr-settings-interop-'));
const name = 'settings-fixture';
const dir = join(home, 'profiles', name);
const doc = join(dir, 'cordis.patch.yml');
const root = join(dir, 'cordis.yml');
const secret = 'fixture-only-setting-secret-' + process.pid;
const namespace = 'llm-deepseek';
const args = ['profile', '--dsh-install', install, '--dsh-home', home, '--profile', name];
const fixtures = [
  { id: namespace, config: { maxTokens: 512, thinking: 'disabled' } },
  { id: 'web-search-deepseek', config: { apiKey: secret, maxTokens: 2048 } },
];
const env = { ...process.env, DSH_HOME: home, DSH_TELEMETRY_DISABLED: '1' };
delete env.DEEPSEEK_API_KEY;
const execOptions = { cwd: home, env, timeout: 60_000, maxBuffer: 4 * 1024 * 1024 };

async function trySettings(flags) {
  let command;
  let status = 0;
  try {
    command = await exec(cli, [...args, ...flags], execOptions);
  } catch (error) {
    assert.equal(error.code, 1, error.message);
    command = error;
    status = error.code;
  }
  assert.ok(!command.stdout.includes(secret) && !command.stderr.includes(secret), 'write-only field leaked');
  assert.doesNotMatch(command.stderr, /close is not a function/);
  return { status, result: JSON.parse(command.stdout) };
}

async function cliSettings(flags, expected = 0) {
  const { status, result } = await trySettings(flags);
  assert.equal(status, expected, result.code);
  return result;
}

function row(view, ns = namespace) {
  const entry = view.settings.find(entry => entry.ns === ns);
  assert.match(entry.revision, /^[a-f\d]{64}$/);
  return entry;
}

async function editInput(filename, revision, operations, ns = namespace) {
  const path = join(home, filename);
  await writeFile(path, JSON.stringify({ namespace: ns, revision, operations }));
  return ['--edit-settings', path];
}

const set = (field, value) => ({ op: 'set', path: [field], value });

async function officialRead() {
  const profile = boot.loadProfileDirectory('dsh', dir, installAnchor);
  const context = { dir, name, home, cwd: home, patchPath: doc, installAnchor,
    startedBundles: profile.layers.map(layer => layer.packageName), telemetryDisabledEnv: '1',
    overlays: [{ id: 'headless-runner', disabled: true }] };
  const resolution = await boot.createRuntimeResolution({ installAnchor, profile });
  const app = await boot.boot('dsh', root, boot.readProfilePatches('dsh', context, profile), async host => {
    host.provide('profileContext', context);
    cmdline.provideCmdline(host, { args: [], exit: () => { assert.fail('unexpected application exit'); } });
    await host.plugin(boot.PluginPackages, { resolution });
  }, pathToFileURL(installAnchor).href);
  try {
    return app.settings.describe({ redactSecrets: true }).find(entry => entry.ns === namespace);
  } finally {
    await app.fiber.dispose();
  }
}

try {
  process.env.DSH_HOME = home;
  delete process.env.DEEPSEEK_API_KEY;
  boot.initProfile(dir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(root, '[]\n');
  await writeFile(doc, JSON.stringify(fixtures));
  const configFiles = [doc, root, join(dir, 'package.json')];
  const diskConfig = () => Promise.all(configFiles.map(file => readFile(file, 'utf8')));
  const originalConfig = await diskConfig();
  const initial = await cliSettings(['--settings']);
  assert.equal(initial.documentPath, doc);
  assert.deepEqual(await diskConfig(), originalConfig);
  const model = row(initial);
  const web = row(initial, 'web-search-deepseek');
  const official = await officialRead();
  assert.equal(model.value.maxTokens, 512);
  assert.deepEqual(model.value, official.value);
  assert.deepEqual(model.base, official.base);
  assert.deepEqual(model.user, official.user);
  assert.equal(web.value.maxTokens, 2048);
  assert.ok(web.secrets.some(field => field.path.join('.') === 'apiKey' && field.set));

  const flags = await editInput('set.json', model.revision, [set('maxTokens', 1024)]);
  const edited = row(await cliSettings(flags));
  assert.equal(edited.value.maxTokens, 1024);
  assert.equal(edited.value.thinking, model.value.thinking);
  assert.notEqual(edited.revision, model.revision);
  assert.equal((await cliSettings(flags, 1)).code, 'SETTINGS_CONFLICT');
  const reopened = row(await cliSettings(['--settings']));
  assert.equal(edited.revision, reopened.revision);
  assert.deepEqual(edited.value, reopened.value);
  assert.equal((await officialRead()).value.maxTokens, 1024);

  const patched = await readFile(doc, 'utf8');
  const invalid = await editInput('invalid.json', edited.revision, [set('maxTokens', 'invalid')]);
  assert.equal((await cliSettings(invalid, 1)).code, 'SETTINGS_EDIT_FAILED');
  assert.equal(await readFile(doc, 'utf8'), patched);
  const overlay = join(home, 'overlay.yml');
  await writeFile(overlay, JSON.stringify([{ id: namespace, config: { maxTokens: 4096 } }]));
  const overlayArgs = ['--patch', overlay];
  const overridden = row(await cliSettings([...overlayArgs, '--settings']));
  assert.equal(overridden.value.maxTokens, 4096);
  const shadowed = await editInput('shadowed.json', overridden.revision, [set('maxTokens', 2048)]);
  assert.equal((await cliSettings([...overlayArgs, ...shadowed], 1)).code, 'SETTINGS_EDIT_FAILED');
  assert.equal(await readFile(doc, 'utf8'), patched);

  const reset = await editInput('reset.json', edited.revision, [{ op: 'unset', path: ['maxTokens'] }]);
  const inherited = row(await cliSettings(reset));
  assert.equal(inherited.value.maxTokens, official.base.maxTokens);
  assert.equal((await officialRead()).value.maxTokens, inherited.value.maxTokens);
  const freshWeb = row(await cliSettings(['--settings']), 'web-search-deepseek');
  const webEdit = await editInput('web.json', freshWeb.revision, [set('maxTokens', 4096)], freshWeb.ns);
  assert.equal(row(await cliSettings(webEdit), freshWeb.ns).value.maxTokens, 4096);
  assert.ok((await readFile(doc, 'utf8')).includes(secret));

  const concurrent = row(await cliSettings(['--settings']));
  const concurrentFlags = await Promise.all([4096, 8192].map(value =>
    editInput(`concurrent-${value}.json`, concurrent.revision, [set('maxTokens', value)])));
  const concurrentlyEdited = await Promise.all(concurrentFlags.map(trySettings));
  assert.deepEqual(concurrentlyEdited.map(({ status }) => status).sort(), [0, 1]);
  const results = concurrentlyEdited.map(({ result }) => result);
  assert.equal(results.filter(result => result.ok).length, 1);
  assert.equal(results.find(result => !result.ok).code, 'SETTINGS_CONFLICT');
  const persisted = (await officialRead()).value.maxTokens;
  assert.equal(persisted, row(results.find(result => result.ok)).value.maxTokens);

  const evidence = { upstreamVersion: version, cordis: require('@deepseek-ai/cordis/package.json').version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    scenarios: ['initialized-headless', 'read-only-config-files', 'official-effective-base-and-user-values',
      'path-edit', 'original-reopen', 'stale-revision', 'invalid-value-keeps-patch', 'command-line-override',
      'unset-restores-inherited-value', 'secret-redaction-and-preservation', 'concurrent-writers'],
    values: { initial: model.value.maxTokens, edited: edited.value.maxTokens, inherited: inherited.value.maxTokens } };
  await writeFile(report, JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence));
} finally {
  await rm(home, { recursive: true, force: true });
}
