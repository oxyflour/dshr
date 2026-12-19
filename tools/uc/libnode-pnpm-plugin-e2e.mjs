// E2E verification: dshr.exe --internal-node-worker (libnode.dll) installs a
// real third-party DSH plugin bundle + transitive dependency via bundled pnpm
// against a loopback npm registry, loads it alongside app.asar via upstream
// app-boot + PluginPackages, verifies host singleton identity & tool execution,
// and removes it cleanly. Zero DeepSeek Harness.exe, zero ELECTRON_RUN_AS_NODE,
// zero external node/npm/pnpm on PATH.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { gzipSync } from 'node:zlib';

const DSHR_EXE = process.env.DSHR_LIBNODE_EXE
  ?? 'C:\\Projects\\dshr-libnode\\target\\debug\\dshr.exe';
const ASAR_PATH = process.env.DSHR_ASAR_PATH
  ?? 'C:\\Projects\\dshr-codex\\target\\debug\\dsh-0.3.0-rc.1\\resources\\app.asar';
const PNPM_CJS = process.env.DSHR_PNPM_CJS
  ?? 'C:\\Projects\\dshr-codex\\target\\debug\\dsh-0.3.0-rc.1\\resources\\runtime\\primary-runtime\\dependencies\\pnpm\\bin\\pnpm.cjs';
const VFS_URL = pathToFileURL(path.resolve('C:\\Projects\\dshr-libnode\\tools\\uc\\libnode-asar-vfs.mjs')).href;

function makeTarHeader(name, size) {
  const buf = Buffer.alloc(512, 0);
  buf.write(name, 0, 100, 'utf8');
  buf.write('0000644\0', 100, 8, 'ascii');
  buf.write('0000000\0', 108, 8, 'ascii');
  buf.write('0000000\0', 116, 8, 'ascii');
  buf.write(size.toString(8).padStart(11, '0') + '\0', 124, 12, 'ascii');
  buf.write('00000000000\0', 136, 12, 'ascii');
  buf.write('        ', 148, 8, 'ascii');
  buf.write('0', 156, 1, 'ascii');
  buf.write('ustar\0', 257, 6, 'ascii');
  buf.write('00', 263, 2, 'ascii');
  let sum = 0;
  for (let i = 0; i < 512; i++) sum += buf[i];
  buf.write(sum.toString(8).padStart(6, '0') + '\0 ', 148, 8, 'ascii');
  return buf;
}

function buildTgz(files) {
  const chunks = [];
  for (const [relPath, content] of Object.entries(files)) {
    const data = Buffer.from(content, 'utf8');
    chunks.push(makeTarHeader('package/' + relPath, data.length));
    chunks.push(data);
    const pad = (512 - (data.length % 512)) % 512;
    if (pad) chunks.push(Buffer.alloc(pad, 0));
  }
  chunks.push(Buffer.alloc(1024, 0));
  const tgz = gzipSync(Buffer.concat(chunks), { level: 9 });
  const integrity = 'sha512-' + createHash('sha512').update(tgz).digest('base64');
  return { tgz, integrity };
}

async function runChildDriver() {
  const { registryUrl, homeDir, profileDir, storeDir, nodeBinDir } = JSON.parse(process.argv[3]);
  assert.equal(process.versions.electron, undefined, 'must not run under Electron');
  assert.equal(process.version, 'v24.10.0', 'must run under embedded libnode v24.10.0');
  const lowerPath = (process.env.PATH ?? '').toLowerCase();
  assert.ok(!lowerPath.includes('program files\\nodejs'), `external nodejs leaked on PATH: ${process.env.PATH}`);
  assert.ok(!lowerPath.includes('deepseek harness'), `official desktop leaked on PATH: ${process.env.PATH}`);

  const installAnchor = path.join(ASAR_PATH, 'dsh', 'node_modules', '@deepseek-ai', 'dsh', 'package.json');
  const req = createRequire(installAnchor);
  const cordis = await import(pathToFileURL(req.resolve('@deepseek-ai/cordis')).href);
  const appBoot = await import(pathToFileURL(req.resolve('@deepseek-ai/dsh-app-boot')).href);
  const pluginOps = await import(pathToFileURL(req.resolve('@deepseek-ai/dsh-plugin-manager/operations')).href);

  // Prepare isolated profile directory with Desktop-equivalent pnpm settings.
  fs.mkdirSync(profileDir, { recursive: true });
  fs.writeFileSync(
    path.join(profileDir, 'package.json'),
    JSON.stringify({
      name: 'dshr-e2e-profile',
      private: true,
      version: '0.0.0',
      dependencies: {},
      dsh: { profile: { bundles: ['@deepseek-ai/dsh-base'] } },
    }, null, 2) + '\n',
  );
  fs.writeFileSync(
    path.join(profileDir, 'pnpm-workspace.yaml'),
    'packages:\n  - .\n\nnodeLinker: hoisted\nautoInstallPeers: false\n',
  );
  fs.writeFileSync(path.join(profileDir, 'cordis.patch.yml'), '[]\n');

  const pnpmEnv = {
    SystemRoot: process.env.SystemRoot ?? 'C:\\Windows',
    TEMP: process.env.TEMP ?? os.tmpdir(),
    TMP: process.env.TMP ?? os.tmpdir(),
    USERPROFILE: homeDir,
    LOCALAPPDATA: homeDir,
    APPDATA: homeDir,
    HOME: homeDir,
    PATH: `${nodeBinDir};C:\\Windows\\System32;C:\\Windows`,
    PNPM_HOME: path.join(homeDir, 'pnpm-home'),
    npm_config_store_dir: storeDir,
    npm_config_cache: path.join(homeDir, 'npm-cache'),
    npm_config_fetch_retries: '0',
    npm_config_update_notifier: 'false',
    npm_config_ignore_scripts: 'true',
  };

  const opContext = {
    profile: 'desktop',
    dir: profileDir,
    installAnchor,
    cwd: profileDir,
    home: homeDir,
  };
  const installOut = [];
  const installRes = await pluginOps.runProfilePnpm(
    opContext,
    ['add', 'dshr-e2e-plugin@1.0.0', '--registry', registryUrl, '--store-dir', storeDir],
    {
      command: DSHR_EXE,
      args: ['--internal-node-worker', PNPM_CJS],
      env: pnpmEnv,
      execution: 'service',
      outputBytes: 64 * 1024,
      onOutput: (text, stream) => installOut.push(`[${stream}] ${text}`),
      idleTimeoutMs: 60_000,
    },
  );
  assert.equal(installRes.exitCode, 0, `pnpm add failed (${installRes.exitCode}):\n${installOut.join('')}`);
  assert.ok(fs.existsSync(path.join(profileDir, 'pnpm-lock.yaml')), 'pnpm-lock.yaml must be written');
  assert.ok(fs.existsSync(path.join(profileDir, 'node_modules', 'dshr-e2e-plugin', 'index.js')), 'plugin must be installed');
  assert.ok(fs.existsSync(path.join(profileDir, 'node_modules', 'dshr-e2e-helper', 'index.js')), 'transitive helper must be installed');

  const manifestAfterAdd = JSON.parse(fs.readFileSync(path.join(profileDir, 'package.json'), 'utf8'));
  assert.equal(manifestAfterAdd.dependencies['dshr-e2e-plugin'], '1.0.0');
  assert.ok(
    manifestAfterAdd.dsh?.profile?.bundles?.includes('dshr-e2e-plugin'),
    `expected bundle activation in manifest: ${JSON.stringify(manifestAfterAdd)}`,
  );

  // Boot upstream app-boot profile resolution + PluginPackages runtime interception.
  const loadedProfile = appBoot.loadProfileDirectory('dsh', profileDir, installAnchor);
  assert.ok(
    loadedProfile.layers.some(layer => layer.packageName === 'dshr-e2e-plugin'),
    `expected dshr-e2e-plugin in loadedProfile.layers: ${JSON.stringify(loadedProfile.layers.map(l => l.packageName))}`,
  );
  const resolution = await appBoot.createRuntimeResolution({ installAnchor, profile: loadedProfile, home: homeDir });
  const ctx = new cordis.Context();
  const pkgFiber = await ctx.plugin(appBoot.PluginPackages, { resolution });

  // Load the third-party plugin through the installed profile path and verify
  // peer singletons resolve directly to app.asar host instances.
  const pluginEntryUrl = pathToFileURL(path.join(profileDir, 'node_modules', 'dshr-e2e-plugin', 'index.js')).href;
  const pluginMod = await import(pluginEntryUrl);
  assert.equal(pluginMod.seenCordis.Context, cordis.Context, 'peer @deepseek-ai/cordis must share host singleton');
  assert.equal(pluginMod.seenCordis, cordis, 'peer @deepseek-ai/cordis module namespace must match host');

  const fiber = ctx.plugin(pluginMod);
  await fiber.await();
  assert.ok(ctx.e2ePlugin, 'plugin service e2ePlugin must be registered');
  const toolOut = await ctx.e2ePlugin.tool.execute({ msg: 'pong' });
  assert.equal(toolOut, 'helper:pong');

  await fiber.dispose();
  await pkgFiber.dispose();

  // Remove the third-party plugin via runProfilePnpm.
  const removeOut = [];
  const removeRes = await pluginOps.runProfilePnpm(
    opContext,
    ['remove', 'dshr-e2e-plugin', '--store-dir', storeDir],
    {
      command: DSHR_EXE,
      args: ['--internal-node-worker', PNPM_CJS],
      env: pnpmEnv,
      execution: 'service',
      outputBytes: 64 * 1024,
      onOutput: (text, stream) => removeOut.push(`[${stream}] ${text}`),
      idleTimeoutMs: 60_000,
    },
  );
  assert.equal(removeRes.exitCode, 0, `pnpm remove failed (${removeRes.exitCode}):\n${removeOut.join('')}`);
  const manifestAfterRemove = JSON.parse(fs.readFileSync(path.join(profileDir, 'package.json'), 'utf8'));
  assert.equal(manifestAfterRemove.dependencies?.['dshr-e2e-plugin'], undefined);
  assert.ok(!fs.existsSync(path.join(profileDir, 'node_modules', 'dshr-e2e-plugin')), 'plugin dir must be removed');

  console.log(JSON.stringify({
    ok: true,
    node: process.version,
    electron: process.versions.electron ?? null,
    installedBundles: loadedProfile.layers.map(l => l.packageName),
    singletonMatched: pluginMod.seenCordis === cordis,
    toolResult: toolOut,
    removed: true,
  }));
}

async function runOuter() {
  const helperManifest = {
    name: 'dshr-e2e-helper',
    version: '1.0.0',
    type: 'module',
    exports: { '.': './index.js' },
  };
  const helperPkg = buildTgz({
    'package.json': JSON.stringify(helperManifest, null, 2) + '\n',
    'index.js': "export const tag = value => 'helper:' + value;\n",
  });

  const pluginManifest = {
    name: 'dshr-e2e-plugin',
    version: '1.0.0',
    type: 'module',
    exports: { '.': './index.js' },
    dsh: { bundle: { patch: ['./cordis.patch.yml'] } },
    dependencies: { 'dshr-e2e-helper': '1.0.0' },
    peerDependencies: { '@deepseek-ai/cordis': '*', '@deepseek-ai/dsh-tools': '*' },
  };
  const pluginPkg = buildTgz({
    'package.json': JSON.stringify(pluginManifest, null, 2) + '\n',
    'cordis.patch.yml': '- insert:\n    - id: e2e-third-party\n      name: dshr-e2e-plugin\n',
    'index.js': [
      "import * as cordis from '@deepseek-ai/cordis';",
      "import { defineTool } from '@deepseek-ai/dsh-tools';",
      "import { tag } from 'dshr-e2e-helper';",
      "export const name = 'e2e-third-party';",
      'export const seenCordis = cordis;',
      'export function apply(ctx) {',
      '  const tool = defineTool({',
      "    name: 'e2e_ping',",
      "    description: 'E2E third-party ping tool',",
      "    parameters: { msg: { type: 'string', required: true, description: 'Input text' } },",
      "    output: { schema: { type: 'string' }, render: (_a, v) => [{ type: 'text', text: v }] },",
      '    async execute({ msg }) { return tag(msg); },',
      '  });',
      "  ctx.provide('e2ePlugin', { tool, cordis });",
      '}',
      '',
    ].join('\n'),
  });

  const requests = [];
  let registryUrl = '';
  const server = http.createServer((req, res) => {
    requests.push(req.url);
    const sendJson = obj => {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify(obj));
    };
    const packument = (manifest, integrity, tgzName) => ({
      name: manifest.name,
      'dist-tags': { latest: manifest.version },
      versions: {
        [manifest.version]: {
          ...manifest,
          dist: { tarball: `${registryUrl}/-/${tgzName}`, integrity },
        },
      },
    });
    if (req.url === '/dshr-e2e-helper') return sendJson(packument(helperManifest, helperPkg.integrity, 'dshr-e2e-helper-1.0.0.tgz'));
    if (req.url === '/dshr-e2e-plugin') return sendJson(packument(pluginManifest, pluginPkg.integrity, 'dshr-e2e-plugin-1.0.0.tgz'));
    if (req.url === '/-/dshr-e2e-helper-1.0.0.tgz') {
      res.writeHead(200, { 'content-type': 'application/octet-stream' });
      return res.end(helperPkg.tgz);
    }
    if (req.url === '/-/dshr-e2e-plugin-1.0.0.tgz') {
      res.writeHead(200, { 'content-type': 'application/octet-stream' });
      return res.end(pluginPkg.tgz);
    }
    res.writeHead(404);
    res.end('not found');
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  registryUrl = `http://127.0.0.1:${server.address().port}`;

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'dshr-pnpm-e2e-'));
  const homeDir = path.join(tmpRoot, 'home');
  const profileDir = path.join(homeDir, 'profiles', 'desktop');
  const storeDir = path.join(tmpRoot, 'pnpm-store');
  const nodeBinDir = path.join(tmpRoot, 'bin');
  fs.mkdirSync(nodeBinDir, { recursive: true });
  fs.mkdirSync(storeDir, { recursive: true });
  fs.writeFileSync(
    path.join(nodeBinDir, 'node.cmd'),
    `@echo off\r\n"${DSHR_EXE}" --internal-node-worker %*\r\n`,
  );

  const selfPath = path.resolve(process.argv[1]);
  const childCfg = JSON.stringify({ registryUrl, homeDir, profileDir, storeDir, nodeBinDir });
  const env = {
    SystemRoot: process.env.SystemRoot ?? 'C:\\Windows',
    TEMP: process.env.TEMP ?? os.tmpdir(),
    TMP: process.env.TMP ?? os.tmpdir(),
    USERPROFILE: homeDir,
    LOCALAPPDATA: homeDir,
    APPDATA: homeDir,
    HOME: homeDir,
    PATH: `${nodeBinDir};C:\\Windows\\System32;C:\\Windows`,
    DSHR_ASAR_PATH: ASAR_PATH,
    PNPM_HOME: path.join(homeDir, 'pnpm-home'),
    npm_config_store_dir: storeDir,
    npm_config_cache: path.join(homeDir, 'npm-cache'),
  };

  try {
    const child = spawn(
      DSHR_EXE,
      ['--internal-node-worker', '--expose-internals', '--import', VFS_URL, selfPath, '--child', childCfg],
      { env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true },
    );
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', chunk => { stdout += chunk.toString('utf8'); });
    child.stderr.on('data', chunk => { stderr += chunk.toString('utf8'); });
    const exitCode = await new Promise((resolve, reject) => {
      child.once('error', reject);
      child.once('close', resolve);
    });
    if (stdout) console.log(stdout.trim());
    if (stderr) console.error(stderr.trim());
    assert.equal(exitCode, 0, `child exited with ${exitCode}`);
    assert.ok(requests.includes('/dshr-e2e-plugin'), `missing plugin packument fetch: ${requests}`);
    assert.ok(requests.includes('/dshr-e2e-helper'), `missing helper packument fetch: ${requests}`);
    assert.ok(requests.includes('/-/dshr-e2e-plugin-1.0.0.tgz'), `missing plugin tarball fetch: ${requests}`);
    assert.ok(requests.includes('/-/dshr-e2e-helper-1.0.0.tgz'), `missing helper tarball fetch: ${requests}`);
    console.log(JSON.stringify({ registryRequests: requests }));
  } finally {
    server.close();
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
}

if (process.argv[2] === '--child') {
  await runChildDriver();
} else {
  await runOuter();
}
