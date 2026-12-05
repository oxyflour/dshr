import assert from 'node:assert/strict';
import { execFileSync, fork, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { on, once } from 'node:events';
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline/promises';
import { inspectDesktopArchive, readLockedDesktopRelease } from '../dsh/desktop-asar.mjs';
import { desktopPluginGraph } from '../dsh/desktop-plugin-graph.mjs';

const args = process.argv.slice(2);
const capturePlugins = args[0] === '--plugins';
const bridgeWindow = args[0] === '--bridge-window';
const bridgeDisabled = args[0] === '--bridge-disabled';
const bridge = bridgeWindow || bridgeDisabled || args[0] === '--bridge';
const [executablePath, cliPath, desktopPath, ...extra] = bridge || capturePlugins ? args.slice(1) : args;
assert.ok(executablePath && !extra.length && (!bridge || cliPath) && (!bridge || bridgeDisabled || desktopPath),
  'usage: node desktop-host-baseline.mjs [--plugins|--bridge|--bridge-window|--bridge-disabled] "path to DeepSeek Harness.exe" [path to dshr.exe [path to dshr-desktop.exe]]');
const executable = resolve(executablePath);
const resources = join(dirname(executable), 'resources');
const archive = join(resources, 'app.asar');
const runtime = join(archive, 'dsh');
const support = join(resources, 'runtime');
const primary = join(support, 'primary-runtime');
const upstream = inspectDesktopArchive(archive, readLockedDesktopRelease);

const target = resolve('target');
mkdirSync(target, { recursive: true });
const home = mkdtempSync(join(target, 'm1-desktop-host-'));
const profile = join(home, 'profiles', 'desktop');
const hostSessions = join(home, 'host-sessions');
const bundles = ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-web-app'];
const native = cliPath && {
  cli: resolve(cliPath),
  dataDir: join(home, 'native-sessions'),
  workspace: join(home, 'workspace'),
  sessionId: 'dshr-permission-baseline',
  script: join(home, 'scripted-model.json'),
};
let hostSessionPath;
mkdirSync(profile, { recursive: true });
writeFileSync(join(profile, 'package.json'), `${JSON.stringify({
  name: 'dsh-profile-desktop',
  private: true,
  dependencies: {},
  dsh: { profile: { bundles } },
}, null, 2)}\n`);
const patches = native ? [
  { id: 'session-persistence-jsonl', config: { root: bridge ? hostSessions : native.dataDir } },
] : [];
if (bridge) {
  const adapter = new URL('../../crates/desktop/compat/', import.meta.url);
  for (const file of ['permissions', 'journal', 'attachments', 'workspace', 'terminal',
    'jobs', 'mcp', 'schedule', 'session-export', 'workspace-changes', 'references']) {
    const source = file + '.mjs';
    copyFileSync(new URL(source, adapter), join(profile, file === 'permissions' ? 'dshr-permissions.mjs' : source));
  }
  patches.push({ insert: [{ id: 'dshr-permissions', name: './dshr-permissions.mjs',
    config: { sessionId: native.sessionId } }] });
}
if (bridgeDisabled) patches.push({ id: 'permission', disabled: true }, { id: 'ui-permission', disabled: true });
writeFileSync(join(profile, 'cordis.patch.yml'), JSON.stringify(patches, null, 2) + '\n');

function nativeCli(args) {
  return execFileSync(native.cli, args, {
    cwd: native.workspace,
    env: { ...process.env, DSH_HOME: join(home, 'native-home') },
    encoding: 'utf8',
    timeout: 10000,
    windowsHide: true,
  });
}

function nativeTurn(preset) {
  nativeCli(['run', '--data-dir', native.dataDir, '--workspace', native.workspace,
    '--session', native.sessionId, '--script', native.script, '--permission-mode', preset,
    '--', 'DSHR desktop compatibility fixture']);
}

function nativeSessionSnapshot() {
  const rows = JSON.parse(nativeCli(['list', '--data-dir', native.dataDir]));
  const fixture = rows.find((row) => row.header.id === native.sessionId);
  assert.ok(fixture, 'the Rust session must remain available');
  const history = JSON.parse(nativeCli(['history', '--data-dir', native.dataDir, '--session', native.sessionId]));
  return {
    sessionCount: rows.length,
    path: fixture.location.path,
    sha256: createHash('sha256').update(readFileSync(fixture.location.path)).digest('hex'),
    events: history.events.map(({ seq, type }) => ({ seq, type })),
  };
}

async function openSessionsSocket(url, headers) {
  const endpoint = new URL('/api/remote.mux', url);
  endpoint.protocol = 'ws:';
  const socket = new WebSocket(endpoint, { headers: { ...headers, origin: url.origin } });
  const lifetime = new AbortController();
  const signal = AbortSignal.any([lifetime.signal, AbortSignal.timeout(15000)]);
  const messages = on(socket, 'message', { signal });
  try {
    await once(socket, 'open', { signal });
  } catch (error) {
    lifetime.abort();
    socket.close();
    throw error;
  }
  return {
    open(streamId, endpoint, args) {
      socket.send(JSON.stringify({ type: 'open', streamId, endpoint, payload: { args } }));
    },
    async next(streamId) {
      for (let item = await messages.next(); !item.done; item = await messages.next()) {
        const [message] = item.value;
        const frame = JSON.parse(message.data);
        if (frame.streamId !== streamId) continue;
        assert.equal(frame.type, 'item', JSON.stringify(frame));
        return frame.value;
      }
      throw new Error(`${streamId} stopped before its next frame`);
    },
    close() {
      lifetime.abort();
      socket.close();
    },
  };
}

if (native) {
  mkdirSync(native.workspace, { recursive: true });
  writeFileSync(native.script, '[{"text":["fixture"]}]\n');
  nativeTurn('read-only');
  if (bridge) {
    const artifact = nativeSessionSnapshot().path;
    cpSync(native.dataDir, hostSessions, { recursive: true });
    hostSessionPath = join(hostSessions, relative(native.dataDir, artifact));
  }
}

async function readWebIndex(ready) {
  const url = new URL(ready.url);
  assert.equal(url.protocol, 'http:');
  assert.equal(url.hostname, '127.0.0.1');
  assert.ok(url.port, 'Host must bind an ephemeral port');
  const signal = AbortSignal.timeout(8000);
  let response = await fetch(url, { redirect: 'manual', signal });
  const headers = {
    cookie: response.headers.getSetCookie().map((cookie) => cookie.split(';', 1)[0]).join('; '),
  };
  if (response.status >= 300 && response.status < 400) {
    const location = response.headers.get('location');
    assert.ok(location, 'the authentication redirect needs a location');
    const index = new URL(location, url);
    assert.equal(index.origin, url.origin, 'the authentication redirect must stay on the Host');
    response = await fetch(index, { headers, redirect: 'error', signal });
    if (response.headers.getSetCookie().length > 0) {
      headers.cookie = response.headers.getSetCookie().map((cookie) => cookie.split(';', 1)[0]).join('; ');
    }
  }
  assert.equal(response.status, 200, 'the authenticated Host must serve the Web index');
  assert.match(response.headers.get('content-type') ?? '', /text\/html/i);
  const html = await response.text();
  assert.match(html, /<html\b/i);
  const observation = { indexStatus: response.status, webIndexServed: true };

  async function callRpc(method, args, authenticated = true) {
    const request = { type: 'client-request', rpcId: method, method, payload: { args } };
    const response = await fetch(new URL('/api/' + method, url), {
      method: 'POST',
      headers: { ...(authenticated ? headers : {}), 'content-type': 'application/json', origin: url.origin },
      body: JSON.stringify(request),
      redirect: 'error',
      signal: AbortSignal.timeout(8000),
    });
    if (!authenticated) return response.status;
    assert.equal(response.status, 200, method);
    const reply = await response.json();
    assert.equal(reply.rpcId, request.rpcId);
    return reply.result;
  }

  async function rpc(method, args) {
    const result = await callRpc(method, args);
    assert.equal(result?.ok, true, JSON.stringify(result?.error));
    return result.value;
  }

  if (capturePlugins) observation.pluginGraph = await desktopPluginGraph(html, rpc);
  if (!native) return observation;

  if (bridgeDisabled) {
    const before = nativeSessionSnapshot();
    const catalog = await fetch(new URL('/api/permissionPresets/catalog', url), {
      method: 'POST', headers: { ...headers, 'content-type': 'application/json', origin: url.origin },
      body: JSON.stringify({ type: 'client-request', rpcId: 'catalog', method: 'permissionPresets/catalog', payload: { args: {} } }),
      redirect: 'error', signal: AbortSignal.timeout(8000),
    });
    assert.ok(catalog.status === 404 || (catalog.ok && (await catalog.json()).result?.ok === false));
    const descriptors = (await rpc('commands/list', { agentId: native.sessionId }))
      .filter(command => command.definitionId === '@deepseek-ai/dsh-permission-presets');
    assert.deepEqual(descriptors, []);
    const result = await callRpc('commands/execute', {
      agentId: native.sessionId, line: '/permission workspace-write', submittedAttachments: [],
    });
    assert.equal(result?.ok, false);
    assert.equal(result.error.code, 'gateway/invocation-unavailable');
    assert.deepEqual(nativeSessionSnapshot(), before);
    return { ...observation, nativeSessionId: native.sessionId, disabledProfileEntries: ['permission', 'ui-permission'],
      catalogStatus: catalog.status, permissionCommandCount: descriptors.length,
      commandRefusal: result.error.code, nativeLogUnchanged: true };
  }

  const catalog = await rpc('permissionPresets/catalog', {});
  const presets = catalog.options.map((option) => option.value);
  assert.ok(presets.includes('read-only') && presets.includes('workspace-write'));

  const projections = [];
  for (const preset of bridge ? ['read-only'] : ['read-only', 'workspace-write']) {
    if (preset !== 'read-only') nativeTurn(preset);
    const before = nativeSessionSnapshot();
    const projected = await rpc('session/projections', { request: { sessionId: native.sessionId } });
    assert.equal(projected.kind, 'sequenced');
    assert.equal(projected.asOfSeq, before.events.at(-1).seq);
    assert.equal(projected.values.permissions.currentValue, preset);
    assert.deepEqual(nativeSessionSnapshot(), before, 'the official Host changed the Rust-authored session during a read');
    projections.push({ currentValue: preset, asOfSeq: projected.asOfSeq, unchangedByHostRead: true });
  }
  if (bridge) {
    const base = nativeSessionSnapshot();
    const beforeMirror = createHash('sha256').update(readFileSync(hostSessionPath)).digest('hex');
    const method = 'commands/execute';
    const descriptors = (await rpc('commands/list', { agentId: native.sessionId }))
      .filter(command => command.definitionId === '@deepseek-ai/dsh-permission-presets');
    assert.equal(descriptors.length, 1);
    const command = { agentId: native.sessionId, line: '/permission workspace-write', submittedAttachments: [] };
    const unauthenticated = await callRpc(method, command, false);
    assert.equal(unauthenticated, 401);
    const stale = await callRpc(method, { ...command, agentId: 'different-session' });
    assert.equal(stale.ok, false);
    assert.equal(stale.error.code, 'gateway/arguments-invalid');
    const unsupported = await callRpc(method, { ...command, line: '/permission danger-full-access' });
    assert.equal(unsupported.ok, false);
    assert.equal(unsupported.error.code, 'gateway/invocation-unavailable');
    assert.deepEqual(nativeSessionSnapshot(), base);
    const changes = [];
    const streams = await openSessionsSocket(url, headers);
    let followOpenedAt;
    let controlReconnect;
    try {
      streams.open('follow', 'session/follow', { request: {
        address: { kind: 'session', sessionId: native.sessionId }, activate: true, assistantStream: true,
      } });
      const opening = await streams.next('follow');
      assert.equal(opening.type, 'snapshot');
      assert.equal(opening.header.id, native.sessionId);
      followOpenedAt = opening.cursor;
      assert.equal(opening.projections.values.permissions.currentValue, 'read-only');
      streams.open('control', 'session/control', {});
      assert.equal((await streams.next('control')).type, 'baseline');
      for (const preset of ['workspace-write', 'workspace-write', 'read-only']) {
        const before = nativeSessionSnapshot();
        const reply = await rpc(method, { ...command, line: `/permission ${preset}` });
        const history = JSON.parse(nativeCli(['history', '--data-dir', native.dataDir, '--session', native.sessionId]));
        const added = history.events.filter(({ seq }) => seq > before.events.at(-1).seq);
        assert.equal(reply.result.kind, 'success');
        assert.equal(added[0].type, 'command/run');
        assert.equal(added[0].data.commandId, reply.commandId);
        assert.equal(added.at(-1).type, 'command/done');
        assert.equal(added.at(-1).data.commandId, reply.commandId);
        const lastPreset = history.events.findLast((event) => event.type === 'permission/preset');
        assert.equal(lastPreset.data.preset, preset);
        const permissionChange = added.findLast(({ type }) => type === 'sandbox/mode');
        if (permissionChange) {
          const control = await streams.next('control');
          assert.deepEqual(control, { type: 'projection', sessionId: native.sessionId, seq: permissionChange.seq,
            changes: [{ key: 'permissions', val: { currentValue: preset } }] });
        }
        changes.push({ preset, throughSeq: added.at(-1).seq, controlSeq: permissionChange?.seq ?? null,
          records: added.map(({ type }) => type) });
      }
      streams.open('control-reopen', 'session/control', {});
      assert.equal((await streams.next('control-reopen')).type, 'baseline');
      controlReconnect = await streams.next('control-reopen');
      assert.equal(controlReconnect.sessionId, native.sessionId);
      assert.equal(controlReconnect.seq, changes.at(-1).controlSeq);
      assert.deepEqual(controlReconnect.changes, [{ key: 'permissions', val: { currentValue: 'read-only' } }]);
    } finally {
      streams.close();
    }
    assert.deepEqual(changes.map(({ records }) => records), [
      ['command/run', 'permission/preset', 'sandbox/mode', 'command/done'],
      ['command/run', 'command/done'],
      ['command/run', 'permission/preset', 'sandbox/mode', 'command/done'],
    ]);
    assert.equal(createHash('sha256').update(readFileSync(hostSessionPath)).digest('hex'), beforeMirror);
    observation.permissionBridge = { followOpenedAt, controlReconnectSeq: controlReconnect.seq,
      commandDefinitionId: descriptors[0].definitionId,
      unauthenticated, staleSession: stale.error.code,
      unsupportedPreset: unsupported.error.code, hostSessionArtifactUnchanged: true, changes };
    if (bridgeWindow) {
      async function changeWhileOpen(windowSignal) {
        const terminal = createInterface({ input: process.stdin, output: process.stderr });
        try {
          await terminal.question('Open the existing session and verify read-only, then press Enter here.\n',
            { signal: AbortSignal.any([windowSignal, AbortSignal.timeout(120000)]) });
        } finally {
          terminal.close();
        }
        const result = await rpc(method, command);
        assert.equal(result.result.kind, 'success');
        const after = nativeSessionSnapshot();
        assert.equal(after.events.at(-1).type, 'command/done');
        observation.permissionBridge.windowCommandCommittedThrough = after.events.at(-1).seq;
        process.stderr.write('Rust committed workspace-write. Verify the updated label and close the window.\n');
      }
      Object.assign(observation, await openCompatibilityWindow(ready, changeWhileOpen));
      assert.equal(createHash('sha256').update(readFileSync(hostSessionPath)).digest('hex'), beforeMirror);
      const afterWindow = nativeSessionSnapshot();
      assert.equal(afterWindow.sessionCount, base.sessionCount);
      assert.equal(afterWindow.events.at(-1).seq, observation.permissionBridge.windowCommandCommittedThrough);
      observation.permissionBridge.windowSessionCountUnchanged = true;
    }
  }
  return { ...observation, nativeSessionId: native.sessionId, presets, projections };
}

async function openCompatibilityWindow(ready, afterOpen) {
  const child = spawn(resolve(desktopPath), ['--compat-window'], {
    cwd: home,
    env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: join(home, 'webview2') },
    stdio: ['pipe', 'ignore', 'inherit'],
  });
  const timeout = setTimeout(() => child.kill(), 150000);
  const lifetime = new AbortController();
  try {
    const exit = new Promise((resolve, reject) => {
      child.once('error', reject);
      child.once('close', resolve);
      child.stdin.once('error', reject);
    });
    child.stdin.end(ready.url + '\n');
    if (afterOpen) await Promise.race([
      afterOpen(lifetime.signal),
      exit.then(() => { throw new Error('the compatibility window closed before the command test'); }),
    ]);
    const code = await exit;
    assert.equal(code, 0, 'the compatibility window failed or timed out');
    return { compatibilityWindowExitCode: code };
  } finally {
    lifetime.abort();
    clearTimeout(timeout);
    if (child.exitCode === null && child.signalCode === null) child.kill();
  }
}

const hostEnvironment = capturePlugins ? Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  /^(path|systemroot|windir|comspec|temp|tmp|userprofile|localappdata|appdata|programdata|programfiles(?:\(x86\))?|pathext|homedrive|homepath)$/i.test(key)))
  : process.env;
const host = fork(join(runtime, 'node_modules', '@deepseek-ai', 'dsh-desktop-host', 'lib', 'index.js'), [
  runtime, profile, primary, join(primary, 'dependencies', 'pnpm', 'bin', 'pnpm.mjs'), join(support, 'bin'),
], {
  cwd: home,
  env: { ...hostEnvironment, DSH_HOME: home, DSH_AGENTS_HOME: join(home, 'agents'), ELECTRON_RUN_AS_NODE: '1' },
  execPath: executable,
  execArgv: ['--expose-internals'],
  silent: true,
});

host.stdout.resume();
let diagnostics = '';
host.stderr.on('data', (bytes) => { diagnostics = (diagnostics + bytes).slice(-4096); });
let shutdownComplete = false;
let failure;
let observation;
let beforeCompatibilityWindow;
const deadline = setTimeout(() => {
  failure ??= new Error('Desktop Host baseline timed out');
  host.kill();
}, desktopPath && (!bridge || bridgeWindow) ? 170000 : 30000);

function applyNativePermission({ sessionId, preset }) {
  if (sessionId !== native.sessionId || !['workspace-write', 'read-only'].includes(preset)) return undefined;
  try {
    return JSON.parse(execFileSync(resolve(desktopPath), ['--compat-permission-probe'], {
      input: JSON.stringify({ sessionId, preset, workspace: native.workspace, dataDir: native.dataDir }) + '\n',
      encoding: 'utf8', cwd: native.workspace, timeout: 4000, windowsHide: true,
      stdio: ['pipe', 'pipe', 'pipe'],
    }));
  } catch (error) {
    diagnostics = (diagnostics + '\n' + (error.stderr ?? error.message)).slice(-4096);
    return undefined;
  }
}

try {
  const exitCode = await new Promise((resolve, reject) => {
    host.once('error', reject);
    host.once('close', resolve);
    host.on('message', (message) => {
      if (message.type === 'ready') {
        readWebIndex(message)
          .then(async (result) => {
            if (desktopPath && !bridge) beforeCompatibilityWindow = nativeSessionSnapshot();
            observation = desktopPath && !bridge ? { ...result, ...await openCompatibilityWindow(message) } : result;
          })
          .catch((error) => { failure = error; })
          .finally(() => {
            if (host.connected) host.send({ type: 'shutdown' }, (error) => { failure ??= error; });
          });
      } else if (bridge && message.type === 'dshr:permission' && typeof message.id === 'string') {
        if (bridgeDisabled) failure ??= new Error('disabled permission plugin reached the Rust command bridge');
        const result = bridgeDisabled ? undefined : applyNativePermission(message);
        if (host.connected) host.send({ type: 'dshr:permission-result', id: message.id, result });
      } else if (message.type === 'shutdown-complete') {
        shutdownComplete = true;
      } else if (message.type === 'fatal') {
        failure = new Error(message.message);
      }
    });
  });
  if (failure) throw failure;
  assert.equal(exitCode, 0, diagnostics);
  assert.ok(observation, 'Desktop Host stopped before serving its Web index');
  assert.ok(shutdownComplete, 'Desktop Host did not acknowledge shutdown');
  if (desktopPath && !bridge) {
    const after = nativeSessionSnapshot();
    observation.compatibilityWindowStorage = {
      sessionCountBefore: beforeCompatibilityWindow.sessionCount,
      sessionCountAfter: after.sessionCount,
      nativeSessionUnchanged: after.sha256 === beforeCompatibilityWindow.sha256,
      nativeEventsAfterInitialRead: after.events.filter(({ seq }) => seq > beforeCompatibilityWindow.events.at(-1).seq),
    };
  }
  console.log(JSON.stringify({ upstream, bundles, ...observation, shutdownComplete, exitCode }, null, 2));
} finally {
  clearTimeout(deadline);
  if (host.connected) host.disconnect();
}
