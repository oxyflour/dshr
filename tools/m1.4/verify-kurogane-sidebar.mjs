import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { createWriteStream, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync, copyFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as wait } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { inspectDesktopArchive, readLockedDesktopRelease } from '../dsh/desktop-asar.mjs';

const exe = resolve(process.argv[2] ?? 'target/debug/examples/kurogane_sidebar.exe');
const official = resolve(process.argv[3] ?? join(process.env.LOCALAPPDATA, 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe'));
const cef = resolve(process.argv[4]);
const cefBesideApplication = cef === dirname(exe);
const rustSessions = process.argv[5] === '--rust-sessions';
const checkProfile = rustSessions && process.argv.includes('--check-profile');
const root = mkdtempSync(resolve('target/kurogane-sidebar-'));
const workspace = join(root, 'workspace');
const home = join(root, 'host');
const sessions = join(home, 'sessions');
const bridge = join(home, 'bridge');
const [a, b] = ['sidebar-test-a', 'sidebar-test-b'];
const sourceLogs = new Map();
const armed = join(workspace, 'waiting-for-b.txt');
const emit = join(workspace, 'emit-while-b-selected.txt');
const away = join(workspace, 'away.txt');
const resumed = join(workspace, 'resumed.txt');
const earlier = 'DSHR-before-switch';
const later = 'DSHR-while-B-selected';
const terminal = '[data-sidebar-terminal] .xterm textarea';
const guide = '[data-sidebar-right-guide-entry="terminal"] button:not([aria-haspopup])';
const report = {
  root, upstream: inspectDesktopArchive(join(official, '..', 'resources/app.asar'), archive => ({
    ...readLockedDesktopRelease(archive), desktopBuildCommit: archive.readJson('package.json').dshBuildCommit,
  })),
  rustSessions, cefBesideApplication, sessions: { a, b }, documents: {}, shells: {}, samples: {},
};
const core = resolve('crates/desktop/compat');
mkdirSync(workspace, { recursive: true });
mkdirSync(bridge, { recursive: true });
writeFileSync(join(workspace, 'sidebar-fixture.txt'), 'Original file tree fixture\n');
for (const [offset, id] of [a, b].entries()) {
  const directory = join(sessions, '--' + workspace.replace(/[:/\\]+/g, '-') + '--', id);
  const now = Date.now() - offset * 1000;
  mkdirSync(directory, { recursive: true });
  const records = [
    { type: 'session', version: 4, id, cwd: workspace, createdAt: now, isSeeded: false, delegationDepth: 0 },
    { type: 'turn/start', seq: 0, time: now, data: { turn: 1 } },
    { type: 'user/message', seq: 1, time: now + 1, surfaceOp: 'append', data: {
      turn: 1, id: 'user', role: 'user', source: { kind: 'human' }, content: [{ type: 'text', text: id }],
    } },
    { type: 'turn/end', seq: 2, time: now + 2, data: { turn: 1, reason: { kind: 'completed' } } },
  ];
  const log = join(directory, 'session.v4.jsonl');
  const data = records.map(record => JSON.stringify(record)).join('\n') + '\n';
  sourceLogs.set(log, data);
  writeFileSync(log, data);
}
writeFileSync(join(home, 'cordis.patch.yml'), `- id: session-persistence-jsonl
  disabled: false
  config:
    root: ${JSON.stringify(sessions)}
    compression: none
- id: desktop-product-telemetry
  disabled: true
- insert:
    - id: dshr-sidebar
      name: ${JSON.stringify(pathToFileURL(join(bridge, 'host.mjs')).href)}
`);
writeFileSync(join(bridge, 'package.json'), JSON.stringify({
  name: 'dshr-sidebar', version: '0.1.0', private: true,
  exports: { './client': './client.js' }, dsh: { client: { platform: 'web' } },
}));
copyFileSync(join(core, 'sidebar-host.mjs'), join(bridge, 'host.mjs'));
writeFileSync(join(bridge, 'client.js'), ['sidebar-client.js', 'sidebar-preview.js']
  .map(name => readFileSync(join(core, name), 'utf8')).join('\n'));

const inherited = new Set(['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile',
  'localappdata', 'appdata', 'programdata', 'programfiles', 'programfiles(x86)', 'pathext', 'homedrive', 'homepath']);
const host = rustSessions ? undefined : spawn(official, [join(core, 'host.mjs'), home], {
  cwd: workspace, windowsHide: true,
  env: { ...Object.fromEntries(Object.entries(process.env).filter(([key]) => inherited.has(key.toLowerCase()))),
    ELECTRON_RUN_AS_NODE: '1' },
});
const messages = [];
if (host) {
  host.stderr.pipe(createWriteStream(join(root, 'host-stderr.log')));
  createInterface({ input: host.stdout }).on('line', line => messages.push(JSON.parse(line)));
}
let app;
let socket;
let count = 0;

async function until(check, message, ms = 25_000) {
  let last;
  for (const deadline = Date.now() + ms; Date.now() < deadline; await wait(125)) {
    if (host && host.exitCode !== null) throw Error('Locked Host exited early: ' + JSON.stringify(messages.at(-1)));
    if (app && app.exitCode !== null) throw Error(`GPUI exited early with code ${app.exitCode}`);
    try {
      const value = await check();
      if (value) return value;
    } catch (error) { last = error; }
  }
  throw Error(message, { cause: last });
}

function native(action, ...args) {
  return execFileSync('pwsh', ['-NoProfile', '-File',
    fileURLToPath(new URL('./embedded-sidebar-window.ps1', import.meta.url)),
    '-ProcessId', app.pid, '-ExtraProcessId', host?.pid ?? 0, '-Executable', exe, '-Action', action, ...args],
  { encoding: 'utf8', windowsHide: true, timeout: 10_000 }).trim();
}

function sample(phase, browserHwnd, expectedViews = 1) {
  const { windows, processes, cefLoaded } = JSON.parse(native('inspect'));
  assert.equal(windows.length, 1, JSON.stringify(windows));
  assert.equal(windows[0].title, 'DSHR');
  assert.ok(windows[0].views.every(view => view.className !== 'WRY_WEBVIEW'), JSON.stringify(windows));
  if (checkProfile) assert.ok(processes.every(process => process.name.toLowerCase() !== 'msedgewebview2'));
  const views = windows[0].views.filter(view => view.chromium);
  assert.equal(views.length, expectedViews, JSON.stringify(windows));
  if (rustSessions) assert.equal(cefLoaded, expectedViews === 1, phase);
  if (browserHwnd !== undefined) assert.equal(views[0].handle, browserHwnd);
  report.samples[phase] = {
    windows, processes, cefLoaded,
    privateBytes: processes.reduce((sum, process) => sum + process.privateBytes, 0),
    workingSet: processes.reduce((sum, process) => sum + process.workingSet, 0),
  };
  return { hwnd: views[0]?.handle, processes };
}

async function command(method, params = {}) {
  const id = ++count;
  const signal = AbortSignal.timeout(5000);
  socket.send(JSON.stringify({ id, method, params }));
  while (true) {
    const [{ data }] = await once(socket, 'message', { signal });
    const message = JSON.parse(data);
    if (message.id !== id) continue;
    assert.ok(!message.error, JSON.stringify(message.error));
    return message.result;
  }
}

async function evaluate(expression) {
  const result = await command('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description);
  return result.result.value;
}

async function typeTerminal(text) {
  await evaluate(`document.querySelector(${JSON.stringify(terminal)}).focus()`);
  await command('Input.insertText', { text });
  for (const type of ['rawKeyDown', 'keyUp']) {
    await command('Input.dispatchKeyEvent', { type, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
  }
}

async function outputLine(expected) {
  const text = await evaluate('document.querySelector("[data-sidebar-terminal]")?.innerText ?? ""');
  return text.split('\n').some(line => line.trim() === expected);
}

async function dismissPreviewNotice() {
  await evaluate(`[...document.querySelectorAll('button')].find(button =>
    ['继续', 'Continue'].includes(button.textContent.trim()) && button.getClientRects().length
    && /预览版说明|Preview Notice/.test(document.body.innerText))?.click()`);
}

function alive(pid) {
  try { process.kill(pid, 0); return true; }
  catch (error) { if (error.code === 'ESRCH') return false; throw error; }
}

async function select(id) {
  if (host) {
    const requestId = String(++count);
    host.stdin.write(JSON.stringify({ type: 'dshr:sidebar-activate', id: requestId, sessionId: id }) + '\n');
    const result = await until(() => messages.find(message => message.type === 'sidebarActivated' && message.id === requestId),
      `Original Host did not restore session ${id}`);
    assert.ok(!result.error, result.error);
    await evaluate(`globalThis.__DSHR_SIDEBAR_REQUEST__ = { sessionId: ${JSON.stringify(id)} };
      window.dispatchEvent(new Event('dshr:sidebar-select'))`);
  } else {
    native('click', '-X', 130, '-Y', id === a ? 464 : 500);
  }
  await until(() => evaluate(`globalThis.__DSHR_SIDEBAR_MOUNTED__ === ${JSON.stringify(id)}`), `No sidebar for ${id}`);
  return evaluate('({ id: globalThis.__DSHR_SIDEBAR_MOUNTED__, document: performance.timeOrigin, origin: location.origin })');
}

async function terminalId(id) {
  return evaluate(`(() => {
    const prefix = 'dsh.terminal.binding.v1.';
    const key = Object.keys(localStorage).find(key => key.startsWith(prefix)
      && JSON.parse(key.slice(prefix.length))[0] === ${JSON.stringify(id)});
    return key && JSON.parse(localStorage.getItem(key));
  })()`);
}

async function snapshot(name) {
  const { data } = await command('Page.captureScreenshot', { format: 'png' });
  writeFileSync(join(root, name + '.png'), Buffer.from(data, 'base64'));
}

async function closeTerminalTab() {
  const control = await evaluate(`(() => {
    const tab = [...document.querySelectorAll('[role="tab"]')].find(tab =>
      tab.getClientRects().length && tab.innerText.trim() === 'cmd.exe');
    if (!tab) return null;
    const bounds = tab.getBoundingClientRect();
    const close = [...tab.parentElement.querySelectorAll('[aria-label], [title]')].filter(control => {
      if (!control.getClientRects().length || !/^(Close|关闭)(?:$|\\s|标签)/i.test(
        control.getAttribute('aria-label') ?? control.getAttribute('title') ?? '')) return false;
      const point = control.getBoundingClientRect();
      return point.x >= bounds.x && point.x <= bounds.right + 20
        && Math.abs(point.y + point.height / 2 - (bounds.y + bounds.height / 2)) < 15;
    }).sort((a, b) => Math.abs(a.getBoundingClientRect().right - bounds.right)
      - Math.abs(b.getBoundingClientRect().right - bounds.right))[0];
    if (close) {
      close.click();
      return { clicked: true };
    }
    return { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 };
  })()`);
  assert.ok(control, 'The original terminal tab is not visible');
  if (control.clicked) return;
  const { x, y } = control;
  await command('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
  await wait(125);
  for (const type of ['mousePressed', 'mouseReleased']) {
    await command('Input.dispatchMouseEvent', { type, button: 'right', clickCount: 1, x, y });
  }
  await until(() => evaluate(`(() => {
    const item = [...document.querySelectorAll('[role="menuitem"]')].find(item =>
      item.getClientRects().length && /^(Close|关闭)(?:$|\\s)/i.test(item.innerText.trim()));
    if (!item) return false;
    item.click();
    return true;
  })()`), 'The original terminal tab close menu did not open', 5000);
}

async function debugPort() {
  const reserve = createServer().listen(0, '127.0.0.1');
  await once(reserve, 'listening');
  const { port } = reserve.address();
  await new Promise(resolve => reserve.close(resolve));
  return port;
}

async function pageTargets(port) {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(1500) });
  return (await response.json()).filter(target => target.type === 'page' && target.url.startsWith('http://127.0.0.1:'));
}

async function connect(target) {
  const connection = new WebSocket(target.webSocketDebuggerUrl);
  await once(connection, 'open', { signal: AbortSignal.timeout(5000) });
  return connection;
}

async function openDesktop(port, ready, browserErrors) {
  const fixture = join(root, 'browser.json');
  if (host) writeFileSync(fixture, JSON.stringify({ url: ready.url, profile: join(root, 'cef-profile'), debug_port: port }));
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => key.toUpperCase() !== 'CEF_PATH'));
  if (!cefBesideApplication) env.CEF_PATH = cef;
  app = spawn(exe, host ? [fixture] : ['--profile', 'desktop', `--remote-debugging-port=${port}`], {
    cwd: rustSessions ? workspace : root,
    env: { ...env, DSHR_DESKTOP_HOME: home, DSHR_DESKTOP_DSH: official },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  app.stdout.pipe(createWriteStream(join(root, 'app-stdout.log'), { flags: 'a' }));
  app.stderr.pipe(createWriteStream(join(root, 'app-stderr.log'), { flags: 'a' }));
  const managerFirst = checkProfile && report.managerFirst === undefined;
  if (rustSessions) {
    await until(() => { native('resize'); return true; }, 'The GPUI desktop did not open');
    await wait(650);
    sample(managerFirst ? 'before-manager' : 'before-sidebar', undefined, 0);
    if (managerFirst) {
      clickPlugins();
    } else {
      await showSidebar();
    }
  }
  const target = await until(async () => (await pageTargets(port))[0], 'Kurogane did not load the original page');
  socket = await connect(target);
  socket.addEventListener('message', ({ data }) => {
    const event = JSON.parse(data);
    if (event.method === 'Runtime.exceptionThrown') {
      browserErrors.push(event.params.exceptionDetails.exception?.description);
    } else if (event.method === 'Runtime.consoleAPICalled' && event.params.type === 'error') {
      browserErrors.push(event.params.args.map(argument => argument.value ?? argument.description).join(' '));
    }
  });
  await command('Runtime.enable');
  await until(async () => {
    await dismissPreviewNotice();
    return evaluate('Boolean(document.getElementById("root") && !document.getElementById("root").inert)');
  }, 'DSH first-run prompt did not clear');
  if (!managerFirst) return select(a);
  await expectManager();
  const { hwnd } = sample('manager-first');
  const firstDocument = await evaluate('performance.timeOrigin');
  clickPlugins();
  await showSidebar();
  const selected = await select(a);
  sample('sidebar-after-manager', hwnd);
  assert.equal(selected.document, firstDocument);
  report.managerFirst = { hwnd, document: firstDocument };
  return selected;
}

async function showSidebar() {
  native('click', '-X', 130, '-Y', 464);
  await wait(500);
  native('click', '-X', 1265, '-Y', 25);
}

function clickPlugins() {
  native('click', '-X', 100, '-Y', 108);
}

async function openManager() {
  clickPlugins();
  await expectManager();
}

async function expectManager() {
  await until(async () => {
    await dismissPreviewNotice();
    return evaluate('document.querySelector("[data-plugin-panel]")?.checkVisibility({ visibilityProperty: true })');
  }, 'The original plugin management page was not mounted');
}

async function closeManager(session) {
  clickPlugins();
  await until(() => evaluate(`!document.documentElement.hasAttribute("data-dshr-plugin-manager")
    && globalThis.__DSHR_SIDEBAR_MOUNTED__ === ${JSON.stringify(session)}`), 'The original sidebar did not return');
}

async function rpc(method, args) {
  const request = { type: 'client-request', method, rpcId: method, payload: { args } };
  const result = await evaluate(`fetch(${JSON.stringify('/api/' + method)}, {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: ${JSON.stringify(JSON.stringify(request))}
  }).then(async response => ({ status: response.status, result: (await response.json()).result }))`);
  assert.equal(result.status, 200, JSON.stringify(result));
  assert.equal(result.result.ok, true, JSON.stringify(result.result));
  return result.result.value;
}

const fileGuide = '[data-sidebar-right-guide-entry="files"]';
const theme = 'document.documentElement.dataset.dsThemeSource';
const voiceBundle = '@deepseek-ai/dsh-experimental-voice-input-bundle';
const shellTimeout = 23456;

async function setVoiceBundleEnabled(enabled) {
  const card = `[data-plugin-package="${voiceBundle}"]`;
  await until(() => evaluate(`(() => {
    const control = document.querySelector(${JSON.stringify(card)})?.querySelector('[role="switch"], input[type="checkbox"]');
    if (!control || control.disabled || control.closest('[inert]') || control.getAttribute('aria-disabled') === 'true') return false;
    control.click();
    return true;
  })()`), 'The original Voice Input bundle switch was unavailable');
  await until(async () => (await rpc('pluginManager/listBundles', {}))
    .some(bundle => bundle.name === voiceBundle && bundle.enabled === enabled),
  `The original bundle switch did not apply enabled=${enabled}`);
  if (enabled) {
    await until(() => evaluate(`(() => {
      const later = [...document.querySelectorAll('[role="dialog"] button')].find(button =>
        /^(Later|稍后)$/.test(button.textContent.trim()) && button.checkVisibility({ visibilityProperty: true }));
      if (!later) return false;
      later.click();
      return true;
    })()`), 'The original Voice Input setup prompt was not available');
  }
}

async function openShellConfig() {
  await until(() => evaluate(`(() => {
    const control = document.querySelector('[data-plugin-item="shell"] button');
    if (!control) return false;
    control.click();
    return true;
  })()`), 'The original Shell settings card was unavailable');
  const field = '#plugin-config-shell-timeout';
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(field)})?.checkVisibility({ visibilityProperty: true }))`),
    'The original Shell settings editor was not visible');
  return field;
}

async function savedShellTimeout() {
  const { namespaces } = await rpc('settings/describe', {});
  return namespaces.find(({ ns }) => ns === 'pwsh-sandbox' || ns === 'bash-sandbox')?.value.timeoutMs;
}

async function editShellTimeout() {
  const field = await openShellConfig();
  await evaluate(`(() => {
    const input = document.querySelector(${JSON.stringify(field)});
    input.focus();
    input.select();
  })()`);
  await command('Input.insertText', { text: String(shellTimeout) });
  await until(() => evaluate(`(() => {
    const save = [...document.querySelectorAll('[data-plugin-config] button')].find(button =>
      !button.disabled && /^(Save|保存)$/.test(button.textContent.trim()));
    if (!save) return false;
    save.click();
    return true;
  })()`), 'The original Shell settings form did not accept the edit');
  await until(async () => await savedShellTimeout() === shellTimeout, 'The original Host did not apply the Shell settings edit');
}

async function setFilesEnabled(enabled) {
  // The locked manager hides the built-in Web bundle's card. Use the same
  // original management RPC from its authenticated page to edit that row.
  const plugins = await rpc('pluginManager/listPlugins', {});
  const files = plugins.find(({ patchId }) => patchId === 'ui-sidebar-files');
  assert.ok(files);
  assert.notEqual(files.enabled, enabled);
  const change = await rpc('pluginManager/setPluginEnabled', { id: files.entryId, enabled });
  assert.equal(change.application, 'applied', JSON.stringify(change));
  assert.equal(change.changed, true);
}

async function expectFiles(enabled) {
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(guide)}))
    && Boolean(document.querySelector(${JSON.stringify(fileGuide)})) === ${enabled}`),
    `The original sidebar did not apply Files enabled=${enabled}`);
}

async function changeTheme(preference) {
  const { namespaces } = await rpc('settings/describe', {});
  const settings = namespaces.find(({ ns }) => ns === 'ui-theme');
  assert.ok(settings);
  const changed = await rpc('settings/mutate', { ns: settings.ns, expectedRevision: settings.revision,
    ops: [{ op: 'set', path: ['preference'], value: preference }] });
  assert.equal(changed.value.preference, preference);
  await until(() => evaluate(`${theme} === ${JSON.stringify(preference)}`), 'The original sidebar did not apply the appearance setting');
}

try {
  const ready = rustSessions ? undefined : await until(() => {
    const fatal = messages.find(message => message.type === 'fatal');
    if (fatal) throw Error(fatal.message);
    return messages.find(message => message.type === 'ready');
  }, 'Locked Host did not start');
  if (host) {
    await until(() => messages.some(message => message.type === 'sidebarOnline'), 'The sidebar composition plugin did not load');
    assert.equal(new URL(ready.url).hostname, '127.0.0.1');
  }
  let port = await debugPort();
  const browserErrors = [];
  report.documents.a = await openDesktop(port, ready, browserErrors);
  if (checkProfile) {
    const before = report.documents.a;
    const { hwnd } = sample('profile-initial');
    const originalTheme = await evaluate(theme);
    const preference = originalTheme === 'dark' ? 'light' : 'dark';
    await expectFiles(true);
    for (const [index, enabled] of [false, true, false].entries()) {
      await openManager();
      if (index === 0) await snapshot('plugin-manager');
      if (enabled) {
        await setVoiceBundleEnabled(true);
        await setVoiceBundleEnabled(false);
        await editShellTimeout();
        await changeTheme(preference);
      }
      await setFilesEnabled(enabled);
      sample(`profile-manager-open-${index + 1}`, hwnd);
      await closeManager(a);
      await expectFiles(enabled);
    }
    assert.equal(await evaluate('performance.timeOrigin'), before.document);
    assert.equal((await pageTargets(port)).length, 1);
    native('close');
    await once(app, 'exit', { signal: AbortSignal.timeout(8000) });
    socket.close();
    port = await debugPort();
    report.documents.a = await openDesktop(port, ready, browserErrors);
    assert.equal(await evaluate(theme), preference);
    assert.equal(await evaluate(`Boolean(document.querySelector(${JSON.stringify(fileGuide)}))`), false);
    const restarted = sample('profile-restarted');
    await openManager();
    const { namespaces } = await rpc('settings/describe', {});
    assert.equal(namespaces.find(({ ns }) => ns === 'ui-theme').value.preference, preference);
    assert.equal(await savedShellTimeout(), shellTimeout);
    const field = await openShellConfig();
    assert.equal(await evaluate(`document.querySelector(${JSON.stringify(field)}).value`), String(shellTimeout));
    await setFilesEnabled(true);
    sample('profile-reenabled-after-restart', restarted.hwnd);
    assert.equal(await evaluate('performance.timeOrigin'), report.documents.a.document);
    await closeManager(a);
    await expectFiles(true);
    report.profile = { plugin: 'ui-sidebar-files', liveTransitions: [false, true, false], restoredEnabled: false,
      reenabledAfterRestart: true, initialTheme: originalTheme, savedTheme: preference, restoredTheme: preference,
      voiceSwitch: [true, false], savedShellTimeout: shellTimeout, restoredShellTimeout: shellTimeout,
      beforeRestart: before, afterRestart: report.documents.a };
  }
  await dismissPreviewNotice();
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(guide)}))`), 'Missing Original terminal guide');
  const { hwnd } = sample('a-guide');
  await evaluate('document.querySelector(\'[data-sidebar-right-guide-entry="files"]\').click()');
  await until(() => evaluate('Boolean(document.querySelector(\'[data-files-path$="sidebar-fixture.txt"]\'))'),
    'The original file tree did not show the workspace fixture');
  report.originalFileTree = true;
  await evaluate('document.querySelector(\'button[aria-label="新标签页"],button[aria-label="New tab" i]\').click()');
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(guide)}))`), 'Missing Original new-tab guide');
  await evaluate(`document.querySelector(${JSON.stringify(guide)}).click()`);
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(terminal)}))`), 'Missing original session A terminal');
  await until(() => evaluate('document.querySelector("[data-sidebar-terminal]")?.innerText.includes("Microsoft Windows")'),
    'The A Shell did not reach its prompt');
  await typeTerminal('set "DSHR_CEF_STATE=original-A" & echo DSHR-before-switch');
  await until(() => outputLine(earlier), 'The original shell did not produce its first output');
  const isShell = process => /^cmd$/i.test(process.name);
  const first = sample('a-terminal', hwnd).processes.filter(isShell);
  assert.equal(first.length, 1);
  report.shells.a = first[0].pid;
  report.shells.aTerminalId = await terminalId(a);
  assert.ok(report.shells.aTerminalId);
  if (checkProfile) {
    await openManager();
    await setFilesEnabled(false);
    sample('profile-terminal-running', hwnd);
    assert.ok(alive(report.shells.a));
    await closeManager(a);
    await until(() => outputLine(earlier), 'A did not retain output after leaving the plugin manager');
    assert.equal(await terminalId(a), report.shells.aTerminalId);
    assert.ok(alive(report.shells.a));
    report.shells.survivedManagement = true;
  }
  const quoted = path => "'" + path.replaceAll("'", "''") + "'";
  const backgroundCommand = [
    `[IO.File]::WriteAllText(${quoted(armed)},'ready')`,
    `while (!(Test-Path -LiteralPath ${quoted(emit)})) { Start-Sleep -Milliseconds 100 }`,
    `Write-Output '${later}'`,
    `[IO.File]::WriteAllText(${quoted(away)},'written')`,
  ].join('; ');
  await typeTerminal(`powershell -NoProfile -Command "${backgroundCommand}"`);
  await until(() => existsSync(armed), 'A did not start the delayed-output command');
  report.documents.b = await select(b);
  assert.ok(!existsSync(away), 'Delayed output was produced before selecting B');
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(guide)}))`), 'Session B did not show Start');
  await evaluate(`document.querySelector(${JSON.stringify(guide)}).click()`);
  await until(() => evaluate(`Boolean(document.querySelector(${JSON.stringify(terminal)}))`), 'Missing original session B terminal');
  await until(() => evaluate('document.querySelector("[data-sidebar-terminal]")?.innerText.includes("Microsoft Windows")'),
    'The B Shell did not reach its prompt');
  await typeTerminal('echo DSHR-session-B');
  await until(() => outputLine('DSHR-session-B'), 'B shell did not produce output');
  writeFileSync(emit, 'B selected');
  await until(() => existsSync(away), 'A did not produce output while B was selected');
  assert.ok(!await outputLine(later), 'B showed Session A output');
  assert.ok(alive(report.shells.a));
  await wait(1500);
  const both = sample('b-settled', hwnd).processes.filter(isShell);
  assert.equal(both.length, 2);
  report.shells.b = both.find(process => process.pid !== report.shells.a).pid;
  report.documents.returned = await select(a);
  assert.deepEqual(report.documents.returned, report.documents.a);
  assert.equal(report.documents.b.document, report.documents.a.document);
  assert.equal((await pageTargets(port)).length, 1);
  await until(() => outputLine(earlier), 'A output from before switching did not return');
  await until(() => outputLine(later), 'A output produced while away did not return');
  assert.ok(!await outputLine('DSHR-session-B'), 'A showed Session B output');
  assert.equal(await terminalId(a), report.shells.aTerminalId);
  await typeTerminal(`echo %DSHR_CEF_STATE% > "${resumed}"`);
  await until(() => existsSync(resumed) && readFileSync(resumed, 'utf8').trim() === 'original-A',
    'The restored terminal did not accept input in the original shell');
  await wait(1500);
  const returned = sample('a-returned-settled', hwnd).processes.filter(isShell);
  assert.deepEqual(returned.map(process => process.pid).sort(), both.map(process => process.pid).sort());
  report.shells.aReturned = returned.find(process => process.pid === report.shells.a).pid;
  report.shells.preSwitchOutput = earlier;
  report.shells.backgroundOutput = later;
  report.shells.resumedInput = true;
  report.browserErrors = browserErrors;
  await snapshot('a-returned');
  await closeTerminalTab();
  await until(() => !alive(report.shells.a), 'Closing A did not clean up its Shell');
  assert.ok(alive(report.shells.b), 'Closing A also stopped B');
  report.shells.closedTabIsolated = true;
  native('close');
  if (app.exitCode === null) await once(app, 'exit', { signal: AbortSignal.timeout(8000) });
  report.passed = true;
} catch (error) {
  report.error = String(error.stack ?? error) + (error.cause ? '\n' + error.cause : '');
  console.error(report.error);
  if (socket?.readyState === WebSocket.OPEN) {
    report.visibleText = await evaluate('document.body?.innerText?.slice(0, 2500)').catch(() => undefined);
    await snapshot('failure').catch(() => {});
  }
  if (app && app.exitCode === null) {
    try { native('capture', '-CapturePath', join(root, 'native-failure.png')); } catch {}
  }
  process.exitCode = 1;
} finally {
  socket?.close();
  if (app && app.exitCode === null) {
    try { native('close'); } catch { app.kill(); }
    if (app.exitCode === null) await once(app, 'exit', { signal: AbortSignal.timeout(8000) }).catch(() => app.kill());
  }
  if (host) {
    host.stdin.end();
    if (host.exitCode === null) await once(host, 'exit', { signal: AbortSignal.timeout(8000) }).catch(() => host.kill());
  }
  if (report.shells.a && report.shells.b) {
    for (let i = 0; i < 50 && (alive(report.shells.a) || alive(report.shells.b)); i++) await wait(100);
    report.shells.cleanedUp = !alive(report.shells.a) && !alive(report.shells.b);
    if (!report.shells.cleanedUp) { report.passed = false; process.exitCode = 1; }
    if (rustSessions) {
      report.rustSourceLogsIntact = [...sourceLogs].every(([path, data]) => readFileSync(path, 'utf8') === data);
      if (!report.rustSourceLogsIntact) { report.passed = false; process.exitCode = 1; }
    }
  }
  writeFileSync(join(root, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(join(root, 'report.json'));
}
