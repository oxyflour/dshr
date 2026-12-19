// Standalone zero-DeepSeek-Harness.exe verification for P-0012:
// Stages a self-contained directory containing dshr.exe + libnode.dll + CEF +
// resources/app.asar (+ unpacked) + resources/runtime/primary-runtime/dependencies/pnpm
// with NO DeepSeek Harness.exe anywhere, DSHR_DESKTOP_DSH unset, scrubbed PATH, and
// isolated LOCALAPPDATA. Verifies:
//   1. Cold normal launch spawns 0 child processes and stays alive.
//   2. dshr.exe --internal-node-worker + embedded crates/plugin-host/src/asar-vfs.mjs
//      + bundled pnpm installs, boots, executes, and uninstalls a real third-party plugin.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, linkSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, copyFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import zlib from 'node:zlib';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const debugDir = resolve(root, 'target/debug');
const dshrExeSrc = resolve(debugDir, 'dshr.exe');
const dshResSrc = process.env.DSHR_DESKTOP_DSH
  ? resolve(dirname(process.env.DSHR_DESKTOP_DSH), 'resources')
  : 'C:/Projects/dshr-codex/target/debug/dsh-0.3.0-rc.1/resources';

assert.ok(existsSync(dshrExeSrc), `Missing ${dshrExeSrc}`);
assert.ok(existsSync(resolve(debugDir, 'libnode.dll')), 'Missing libnode.dll');
assert.ok(existsSync(resolve(dshResSrc, 'app.asar')), `Missing ${dshResSrc}/app.asar`);

const stage = mkdtempSync(join(tmpdir(), 'dshr-standalone-'));
const appDir = join(stage, 'app');
const localAppData = join(stage, 'localappdata');
const profile = join(stage, 'profile');
const pnpmStore = join(stage, 'pnpm-store');
const home = join(stage, 'home');
mkdirSync(join(appDir, 'resources', 'runtime', 'primary-runtime', 'dependencies'), { recursive: true });
mkdirSync(localAppData, { recursive: true });
mkdirSync(profile, { recursive: true });
mkdirSync(pnpmStore, { recursive: true });
mkdirSync(home, { recursive: true });

// Link or copy dshr.exe + libnode.dll + CEF runtime files into appDir.
for (const entry of [
  'dshr.exe', 'libnode.dll', 'dshr-rg.exe', 'libcef.dll', 'chrome_elf.dll',
  'd3dcompiler_47.dll', 'dxcompiler.dll', 'dxil.dll', 'icudtl.dat',
  'resources.pak', 'chrome_100_percent.pak', 'chrome_200_percent.pak',
  'v8_context_snapshot.bin', 'vulkan-1.dll', 'vk_swiftshader.dll',
  'vk_swiftshader_icd.json',
]) {
  const src = join(debugDir, entry);
  if (existsSync(src)) copyFileSync(src, join(appDir, entry));
}
if (existsSync(join(debugDir, 'locales'))) {
  symlinkSync(join(debugDir, 'locales'), join(appDir, 'locales'), 'junction');
}
try {
  linkSync(join(dshResSrc, 'app.asar'), join(appDir, 'resources', 'app.asar'));
} catch {
  copyFileSync(join(dshResSrc, 'app.asar'), join(appDir, 'resources', 'app.asar'));
}
symlinkSync(join(dshResSrc, 'app.asar.unpacked'), join(appDir, 'resources', 'app.asar.unpacked'), 'junction');
symlinkSync(
  join(dshResSrc, 'runtime', 'primary-runtime', 'dependencies', 'pnpm'),
  join(appDir, 'resources', 'runtime', 'primary-runtime', 'dependencies', 'pnpm'),
  'junction',
);

const standaloneExe = join(appDir, 'dshr.exe');
assert.ok(!existsSync(join(appDir, 'DeepSeek Harness.exe')), 'DeepSeek Harness.exe must not exist in standalone dir');

function tarEntry(name, content) {
  const data = Buffer.from(content, 'utf8');
  const header = Buffer.alloc(512);
  header.write(name, 0, Math.min(name.length, 100), 'utf8');
  header.write('0000644\0', 100, 8, 'ascii');
  header.write('0000000\0', 108, 8, 'ascii');
  header.write('0000000\0', 116, 8, 'ascii');
  header.write(data.length.toString(8).padStart(11, '0') + '\0', 124, 12, 'ascii');
  header.write('00000000000\0', 136, 12, 'ascii');
  header.write('        ', 148, 8, 'ascii');
  header.write('0', 156, 1, 'ascii');
  header.write('ustar\0', 257, 6, 'ascii');
  header.write('00', 263, 2, 'ascii');
  let sum = 0;
  for (let i = 0; i < 512; i++) sum += header[i];
  header.write(sum.toString(8).padStart(6, '0') + '\0 ', 148, 8, 'ascii');
  const pad = (512 - (data.length % 512)) % 512;
  return Buffer.concat([header, data, Buffer.alloc(pad)]);
}

function buildTgz(files) {
  const tar = Buffer.concat([
    ...Object.entries(files).map(([name, content]) => tarEntry('package/' + name, content)),
    Buffer.alloc(1024),
  ]);
  return zlib.gzipSync(tar);
}

const helperPkg = buildTgz({
  'package.json': JSON.stringify({ name: 'dshr-sa-helper', version: '1.0.0', type: 'module', main: 'index.js' }),
  'index.js': 'export const ping = () => "standalone:ok";\n',
});
const pluginPkg = buildTgz({
  'package.json': JSON.stringify({
    name: 'dshr-sa-plugin', version: '1.0.0', type: 'module', main: 'index.js',
    dsh: { bundle: { patch: ['./cordis.patch.yml'] } },
    dependencies: { 'dshr-sa-helper': '1.0.0' },
    peerDependencies: { '@deepseek-ai/cordis': '*', '@deepseek-ai/dsh-tools': '*' },
  }),
  'cordis.patch.yml': '- insert:\n    - id: sa-third-party\n      name: dshr-sa-plugin\n',
  'index.js': [
    "import { Service } from '@deepseek-ai/cordis';",
    "import { defineTool } from '@deepseek-ai/dsh-tools';",
    "import { ping } from 'dshr-sa-helper';",
    "export const meta = { id: 'dshr-sa-plugin', version: '1.0.0' };",
    "export const probe = { Service, defineTool, run: () => ping() };",
  ].join('\n'),
});

const integrityOf = buf => 'sha512-' + createHash('sha512').update(buf).digest('base64');
const packument = (name, buf, baseUrl, deps = {}) => ({
  name,
  'dist-tags': { latest: '1.0.0' },
  versions: {
    '1.0.0': {
      name, version: '1.0.0', dependencies: deps,
      dist: {
        tarball: `${baseUrl}/-/${name}-1.0.0.tgz`,
        shasum: createHash('sha1').update(buf).digest('hex'),
        integrity: integrityOf(buf),
      },
    },
  },
});

const server = http.createServer((req, res) => {
  const url = (req.url ?? '').split('?')[0];
  const baseUrl = `http://127.0.0.1:${server.address().port}`;
  if (url === '/dshr-sa-helper') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify(packument('dshr-sa-helper', helperPkg, baseUrl)));
  } else if (url === '/dshr-sa-plugin') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify(packument('dshr-sa-plugin', pluginPkg, baseUrl, { 'dshr-sa-helper': '1.0.0' })));
  } else if (url === '/-/dshr-sa-helper-1.0.0.tgz') {
    res.writeHead(200, { 'content-type': 'application/gzip' });
    res.end(helperPkg);
  } else if (url === '/-/dshr-sa-plugin-1.0.0.tgz') {
    res.writeHead(200, { 'content-type': 'application/gzip' });
    res.end(pluginPkg);
  } else {
    res.writeHead(404);
    res.end('not found');
  }
});

let smokeProc;
try {
  // Check 1: Cold normal launch from standalone dir with DSHR_DESKTOP_DSH unset and no DeepSeek Harness.exe.
  const smokeEnv = {
    SystemRoot: process.env.SystemRoot ?? 'C:\\Windows',
    WINDIR: process.env.WINDIR ?? 'C:\\Windows',
    ComSpec: process.env.ComSpec ?? 'C:\\Windows\\System32\\cmd.exe',
    TEMP: tmpdir(),
    TMP: tmpdir(),
    LOCALAPPDATA: localAppData,
    PATH: 'C:\\Windows\\System32;C:\\Windows',
  };
  smokeProc = spawn(standaloneExe, [], { cwd: appDir, env: smokeEnv, windowsHide: true });
  await new Promise(r => setTimeout(r, 3000));
  assert.equal(smokeProc.exitCode, null, 'Standalone dshr.exe exited prematurely during cold launch');
  const childCount = Number(execFileSync('powershell.exe', [
    '-NoProfile', '-Command',
    `@(Get-CimInstance Win32_Process -Filter "ParentProcessId = ${smokeProc.pid}").Count`,
  ], { encoding: 'utf8' }).trim());
  assert.equal(childCount, 0, `Standalone cold launch spawned ${childCount} child process(es)`);
  smokeProc.kill();
  await once(smokeProc, 'exit');
  smokeProc = undefined;

  // Check 2: Embedded asar-vfs.mjs + bundled pnpm third-party plugin E2E using standalone dshr.exe --internal-node-worker.
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const registry = `http://127.0.0.1:${server.address().port}`;
  const asarVfs = readFileSync(resolve(root, 'crates/plugin-host/src/asar-vfs.mjs'), 'utf8');
  const vfsFile = join(stage, 'asar-vfs.mjs');
  const runnerFile = join(stage, 'run-e2e.mjs');
  writeFileSync(vfsFile, asarVfs, 'utf8');
  writeFileSync(runnerFile, [
    "import assert from 'node:assert/strict';",
    "import { mkdirSync, writeFileSync } from 'node:fs';",
    "import { join } from 'node:path';",
    "import { pathToFileURL } from 'node:url';",
    "import { createRequire } from 'node:module';",
    `await import(${JSON.stringify(pathToFileURL(vfsFile).href)});`,
    "const asarDsh = process.argv[2];",
    "const req = createRequire(join(asarDsh, 'package.json'));",
    "const installAnchor = req.resolve('@deepseek-ai/dsh/package.json');",
    "const cordisHost = await import(pathToFileURL(req.resolve('@deepseek-ai/cordis')).href);",
    "const appBoot = await import(pathToFileURL(req.resolve('@deepseek-ai/dsh-app-boot')).href);",
    "const pmOps = await import(pathToFileURL(req.resolve('@deepseek-ai/dsh-plugin-manager/operations')).href);",
    `const profileDir = ${JSON.stringify(profile)};`,
    `const homeDir = ${JSON.stringify(home)};`,
    `const pnpmPath = ${JSON.stringify(join(appDir, 'resources/runtime/primary-runtime/dependencies/pnpm/bin/pnpm.cjs'))};`,
    `const storeDir = ${JSON.stringify(pnpmStore)};`,
    `const registry = ${JSON.stringify(registry)};`,
    "appBoot.initProfile(profileDir, ['@deepseek-ai/dsh-base']);",
    "const binDir = join(profileDir, '.shim-bin'); mkdirSync(binDir, { recursive: true });",
    "writeFileSync(join(binDir, 'node.cmd'), '@echo off\\r\\n\"%DSH_DESKTOP_NODE_EXECUTABLE%\" --internal-node-worker %*\\r\\n');",
    "const env = { ...process.env, DSH_DESKTOP_NODE_EXECUTABLE: process.execPath, PATH: binDir + ';' + (process.env.PATH ?? ''), PNPM_HOME: join(homeDir, 'pnpm-home'), npm_config_store_dir: storeDir, npm_config_cache: join(homeDir, 'npm-cache'), npm_config_fetch_retries: '0', npm_config_update_notifier: 'false', npm_config_ignore_scripts: 'true' };",
    "const opContext = { profile: 'desktop', dir: profileDir, installAnchor, cwd: profileDir, home: homeDir };",
    "const pmOpts = { command: process.execPath, args: ['--internal-node-worker', pnpmPath], env, execution: 'service', outputBytes: 64 * 1024, onOutput: () => {}, idleTimeoutMs: 60_000 };",
    "const addRes = await pmOps.runProfilePnpm(opContext, ['add', 'dshr-sa-plugin@1.0.0', '--registry', registry, '--store-dir', storeDir], pmOpts);",
    "assert.equal(addRes.exitCode, 0, 'pnpm add failed: ' + addRes.exitCode);",
    "const loadedProfile = appBoot.loadProfileDirectory('dsh', profileDir, installAnchor);",
    "assert.ok(loadedProfile.layers.some(l => l.packageName === 'dshr-sa-plugin'));",
    "const resolution = await appBoot.createRuntimeResolution({ installAnchor, profile: loadedProfile, home: homeDir });",
    "const ctx = new cordisHost.Context();",
    "const pkgFiber = await ctx.plugin(appBoot.PluginPackages, { resolution });",
    "const mod = await import(pathToFileURL(join(profileDir, 'node_modules/dshr-sa-plugin/index.js')).href);",
    "const singletonMatched = mod.probe.Service === cordisHost.Service && typeof mod.probe.defineTool === 'function';",
    "assert.equal(singletonMatched, true);",
    "const toolResult = mod.probe.run();",
    "assert.equal(toolResult, 'standalone:ok');",
    "await pkgFiber.dispose();",
    "const rmRes = await pmOps.runProfilePnpm(opContext, ['remove', 'dshr-sa-plugin', '--store-dir', storeDir], pmOpts);",
    "assert.equal(rmRes.exitCode, 0, 'pnpm remove failed: ' + rmRes.exitCode);",
    "console.log(JSON.stringify({ ok: true, node: process.version, electron: process.versions.electron ?? null, installedBundles: loadedProfile.layers.map(l => l.packageName), singletonMatched, toolResult, removed: true }));",
  ].join('\n'), 'utf8');

  const child = spawn(
    standaloneExe,
    ['--internal-node-worker', '--expose-internals', runnerFile, join(appDir, 'resources', 'app.asar', 'dsh')],
    {
      cwd: appDir,
      env: { ...smokeEnv, DSH_HOME: home },
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    },
  );
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8');
  child.stderr.setEncoding('utf8');
  child.stdout.on('data', d => { stdout += d; });
  child.stderr.on('data', d => { stderr += d; });
  const [code] = await once(child, 'exit');
  assert.equal(code, 0, `Standalone pnpm E2E failed (${code})\nstdout:\n${stdout}\nstderr:\n${stderr}`);
  const resultLine = stdout.trim().split('\n').at(-1);
  const result = JSON.parse(resultLine);
  assert.equal(result.ok, true);
  assert.equal(result.electron, null);
  assert.equal(result.singletonMatched, true);
  assert.equal(result.toolResult, 'standalone:ok');
  assert.equal(result.removed, true);
  console.log('STANDALONE_COLD_LAUNCH_OK childCount=0');
  console.log('STANDALONE_PNPM_OK ' + resultLine);
} finally {
  if (smokeProc && smokeProc.exitCode === null) smokeProc.kill();
  server.close();
  try { rmSync(stage, { recursive: true, force: true }); } catch {}
}
