import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const [installArgument, exeArgument = 'target/release/dshr.exe', count = '0', report] = process.argv.slice(2);
assert.ok(installArgument, 'Pass the directory containing the locked DSH installation');
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const install = resolve(installArgument);
const exe = resolve(exeArgument);
const upstream = createRequire(join(install, 'package.json'));
const dshManifest = upstream('@deepseek-ai/dsh/package.json');
const pins = JSON.parse(readFileSync(new URL('../uc/registry.json', import.meta.url)));
const release = Object.values(pins).find(pin => pin?.tag === 'dsh-v' + dshManifest.version);
assert.ok(release, 'profile reference must be pinned');
const dshDir = dirname(upstream.resolve('@deepseek-ai/dsh/package.json'));
const dsh = resolve(dshDir, dshManifest.bin.dsh);
const includeEntry = upstream.resolve('@deepseek-ai/cordis-plugin-include');
const { entryListSchema, parseEntryYaml } = await import(pathToFileURL(includeEntry));
const load = parseEntryYaml ?? createRequire(includeEntry)('js-yaml').load;
const base = '@deepseek-ai/dsh-base';
const headless = '@deepseek-ai/dsh-headless';

const fixtureRoot = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(fixtureRoot, { recursive: true });
const scratch = mkdtempSync(join(fixtureRoot, 'dshr-profile-interop-'));
const home = join(scratch, 'dsh-home');
const env = { ...process.env, DSH_HOME: home };
const patch = 'cordis.patch.yml';

function write(file, contents) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, contents);
  return file;
}

function manifest(dir, data) {
  return write(join(dir, 'package.json'), JSON.stringify(data));
}

function profile(name, bundles) {
  const dir = join(home, 'profiles', name);
  manifest(dir, { name: `dsh-profile-${name}`, private: true, dependencies: {}, dsh: { profile: { bundles } } });
  return dir;
}

function call(which, name, flags = [], installDir = install) {
  const args = ['--profile', name, ...flags];
  const start = process.hrtime.bigint();
  const result = which === 'rust'
    ? spawnSync(exe, ['profile', '--dsh-install', installDir, ...args], { env, encoding: 'utf8' })
    : spawnSync(process.execPath, [dsh, ...args], { env, encoding: 'utf8' });
  if (result.error) throw result.error;
  return { ...result, elapsedMs: Number(process.hrtime.bigint() - start) / 1e6 };
}

function check(name, defaultOnly, overlays = []) {
  const flags = overlays.flatMap(file => ['--patch', file]);
  if (defaultOnly) flags.push('--dump-default-config');
  const actual = call('rust', name, flags);
  const official = call('official', name, defaultOnly ? flags : [...flags, '--dump-config']);
  assert.equal(actual.status, 0, actual.stderr);
  assert.equal(official.status, 0, official.stderr);
  const plan = JSON.parse(actual.stdout);
  assert.equal(plan.profile, name);
  assert.equal(plan.upstreamVersion, dshManifest.version);
  assert.deepEqual(plan.entries, load(official.stdout, { schema: entryListSchema }));
  return { plan, official };
}

profile('base', [base]);
const baseDefault = check('base', true).plan;
assert.deepEqual(baseDefault.bundles.map(bundle => bundle.package), [base]);
assert.ok(!baseDefault.entries.some(row => row.id === 'headless-runner'));
const headlessDir = join(home, 'profiles', 'headless');
assert.ok(!existsSync(headlessDir));
const first = call('rust', 'headless', ['--dump-default-config']);
assert.equal(first.status, 0, first.stderr);
assert.ok(!existsSync(headlessDir), 'read-only assembly must not initialize a DSH profile');
const headlessDefault = check('headless', true).plan;
assert.deepEqual(JSON.parse(first.stdout), headlessDefault);
assert.deepEqual(headlessDefault.bundles.map(bundle => bundle.package), [base, headless]);
assert.deepEqual(headlessDefault.entries.find(row => row.id === 'headless-runner').inject, ['headlessStartup']);
assert.deepEqual(headlessDefault.entries.find(row => row.id === 'hmr').disabled, true);
assert.equal(headlessDefault.entries.find(row => row.id === 'headless-runner').config.json.__jsExpr, 'ctx.headlessStartup.json');

const legacyDir = profile('headless', [base, '@deepseek-ai/dsh-web-app', headless]);
const legacyManifest = join(legacyDir, 'package.json');
const beforeLegacy = readFileSync(legacyManifest);
const legacy = call('rust', 'headless', ['--dump-default-config']);
assert.equal(legacy.status, 0, legacy.stderr);
assert.deepEqual(readFileSync(legacyManifest), beforeLegacy);
assert.deepEqual(JSON.parse(legacy.stdout).entries, check('headless', true).plan.entries);

const addon = '@dshr-fixture/addon';
const custom = profile('interop', [base, headless, addon]);
manifest(join(custom, 'node_modules', base), { name: base, version: '999.0.0' });
const addonDir = join(custom, 'node_modules', addon);
manifest(addonDir, { name: addon, version: '1.0.0', dsh: { bundle: { patch: ['./first.yml', './second.yml'] } } });
write(join(addonDir, 'first.yml'), '- insert: [{ id: addon, name: "@dshr-fixture/addon", config: { initial: true } }]\n');
write(join(addonDir, 'second.yml'), '- id: addon\n  config: { stage: bundle-second }\n');
write(join(custom, patch), '- id: agent-default-model\n  config: { model: profile, obsolete: true }\n');
write(join(home, patch), '- id: agent-default-model\n  config: { model: home, inherited: true }\n');
const overlayOne = write(join(scratch, 'layers', '1.yml'), `
- id: agent-default-model
  config: { model: overlay-one }
- id: session-title
  name: '@dshr-fixture/assert-mismatch'
  config: { shouldNotApply: true }
- insert:
    - id: group
      group: true
      config:
        - id: nested
          name: './例 #.mjs'
          config: { source: overlay-one }
`);
const overlayTwo = write(join(scratch, 'layers', '2.yml'), `
- id: agent-default-model
  config: &replaced { model: overlay-two, feature: TRUE, unset: Null }
- id: group
  insert:
    - id: also-nested
      name: node:fs
      config: *replaced
- id: nested
  config:
    deferred: !!js >-
      ctx.headlessStartup.task
- id: nonexisting
  disabled: true
`);
const customCheck = check('interop', false, [overlayOne, overlayTwo]);
const { plan: layered, official } = customCheck;
assert.equal(layered.bundles[0].version, dshManifest.version);
assert.equal(layered.bundles[2].patchFiles.length, 2);
assert.deepEqual(layered.entries.find(row => row.id === 'addon').config, { stage: 'bundle-second' });
assert.deepEqual(layered.entries.find(row => row.id === 'agent-default-model').config, {
  model: 'overlay-two', feature: true, unset: null,
});
const nested = layered.entries.find(row => row.id === 'group').config;
assert.equal(nested.length, 2);
assert.equal(nested[0].name, pathToFileURL(join(dirname(overlayOne), '例 #.mjs')).href);
assert.match(official.stderr, /name mismatch/);
assert.match(official.stderr, /entry .*nonexisting.* not found/);
assert.equal(layered.warnings.length, 2);

const broken = profile('broken', [base, headless]);
write(join(broken, patch), 'config: invalid-top-level');
assert.deepEqual(check('broken', true).plan.entries, headlessDefault.entries);
const invalid = call('rust', 'broken');
assert.notEqual(invalid.status, 0);
assert.match(invalid.stderr, /cordis\.patch\.yml.*top-level YAML patch array/);
assert.notEqual(call('official', 'broken', ['--dump-config']).status, 0);
const missing = '@dshr-fixture/missing';
profile('missing', [base, missing]);
const missingResult = call('rust', 'missing');
assert.notEqual(missingResult.status, 0);
assert.match(missingResult.stderr, /cannot resolve DSH bundle.*@dshr-fixture\/missing/);
const wrongDir = join(scratch, 'wrong-install');
manifest(join(wrongDir, 'node_modules/@deepseek-ai/dsh'), { name: '@deepseek-ai/dsh', version: '0.0.1' });
const wrongResult = call('rust', 'headless', [], wrongDir);
assert.notEqual(wrongResult.status, 0);
assert.match(wrongResult.stderr, /0\.0\.1, expected locked version 0\.2\.2-rc\.5/);

const runtimeDir = profile('runtime', [base, headless]);
write(join(runtimeDir, 'runtime.yml'), `
- id: session-persistence-jsonl
  config: { root: upstream-data, compression: none }
- id: session-title
  config: { fallbackMaxWords: 2, fallbackMaxBytes: 32, maxTitleBytes: 96 }
- id: session-title-llm
  disabled: true
`);
write(join(runtimeDir, 'disabled-title.yml'), '- { id: session-title, disabled: true }\n');
write(join(runtimeDir, 'disabled-storage.yml'), '- { id: session-persistence-jsonl, disabled: true }\n');
const sessionProfile = join(runtimeDir, 'dshr.json');
function configureRuntime(extra) {
  write(sessionProfile, JSON.stringify({
    dataDir: 'trial-data', dshInstall: install,
    dshProfile: { home: '../..', name: 'runtime', patches: ['runtime.yml', ...extra] },
  }));
}

const id = 'profile-session';
const turnScript = fileURLToPath(new URL('../m0.2/scripted-model.json', import.meta.url));
function session(command, args = [], succeeds = true) {
  const result = spawnSync(exe, [command, '--profile', sessionProfile, '--session', id, ...args], { cwd: runtimeDir, env, encoding: 'utf8' });
  if (result.error) throw result.error;
  if (succeeds) assert.equal(result.status, 0, result.stderr);
  else assert.notEqual(result.status, 0);
  return succeeds ? result.stdout : result.stderr;
}

configureRuntime([]);
assert.match(session('run', ['--script', turnScript, '--allow-tool', 'count_chars', '--', 'one two three four']), /确认完成/);
const location = JSON.parse(session('stat')).location.path;
assert.ok(location.startsWith(join(runtimeDir, 'trial-data')));
assert.ok(location.endsWith('session.v4.jsonl'));
assert.ok(!existsSync(join(runtimeDir, 'upstream-data')));
const fallback = JSON.parse(session('title', ['--refresh']));
assert.equal(fallback.title, 'one two');
const rename = JSON.parse(session('title', ['--rename', '界'.repeat(40)]));
assert.equal(Buffer.byteLength(rename.title), 96);
assert.equal(rename.title, '界'.repeat(32));
const beforeDisable = readFileSync(location);
const originalBackend = JSON.parse(session('history', ['--persistence', 'dsh']));
assert.equal(originalBackend.events.at(-1).data.title, rename.title);
assert.deepEqual(originalBackend, JSON.parse(session('history')));
configureRuntime(['disabled-title.yml']);
assert.match(session('title', ['--rename', 'unwanted'], false), /session-title is disabled/);
configureRuntime(['disabled-storage.yml']);
assert.match(session('stat', [], false), /session-persistence-jsonl is disabled/);
assert.deepEqual(readFileSync(location), beforeDisable);

const pairs = [];
const warmups = trials && 2;
for (let index = 0; index < trials + warmups; index += 1) {
  const pair = {};
  for (const which of index % 2 ? ['rust', 'official'] : ['official', 'rust']) {
    const result = call(which, 'headless', ['--dump-default-config']);
    assert.equal(result.status, 0, result.stderr);
    const entries = which === 'rust' ? JSON.parse(result.stdout).entries : load(result.stdout, { schema: entryListSchema });
    assert.deepEqual(entries, headlessDefault.entries);
    pair[`${which}Ms`] = result.elapsedMs;
  }
  if (index >= warmups) pairs.push(pair);
}

function quantile(values, fraction) {
  const sorted = values.toSorted((a, b) => a - b);
  return sorted[Math.ceil(sorted.length * fraction) - 1];
}

const evidence = {
  upstreamVersion: dshManifest.version, upstreamTag: release.tag,
  upstreamCommit: release.commit,
  node: process.version, platform: process.platform, arch: process.arch,
  defaultEntries: { base: baseDefault.entries.length, headless: headlessDefault.entries.length },
  expandedUserProfileEntries: layered.entries.length,
  runtime: { encoding: 'jsonl', nativeAndOriginalHistoryEqual: true, title: { fallback: fallback.title, maxTitleBytes: 96 }, disabledEntriesRejected: true },
  verified: ['ordered entries and config including unevaluated !!js', 'profile is read-only',
    'legacy tuple', 'bundle patch array and install precedence', 'profile/home/argv precedence',
    'replacement config, nested inserts and local file URL', 'warning on stale id and name mismatch',
    'invalid patch, missing bundle, wrong release', 'default dump ignores broken user patch'],
  ...(trials ? {
    workload: 'initialized Headless default config dump, process launch to exit, both entry lists verified',
    warmups, trials, pairs,
    p50Ms: Object.fromEntries(['rustMs', 'officialMs'].map(key => [key, quantile(pairs.map(pair => pair[key]), 0.5)])),
    p95Ms: Object.fromEntries(['rustMs', 'officialMs'].map(key => [key, quantile(pairs.map(pair => pair[key]), 0.95)])),
  } : {}),
};
const json = `${JSON.stringify(evidence, null, 2)}\n`;
if (report) write(resolve(report), json);
process.stdout.write(json);
