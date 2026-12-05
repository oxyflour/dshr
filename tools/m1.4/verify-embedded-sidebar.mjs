import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { createWriteStream, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { release } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as wait } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { inspectDesktopArchive, readLockedDesktopRelease } from '../dsh/desktop-asar.mjs';

const desktop = resolve(process.argv[2] ?? 'target/debug/dshr.exe');
const official = resolve(process.argv[3] ?? join(process.env.LOCALAPPDATA, 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe'));
assert.ok(existsSync(desktop) && existsSync(official), 'Provide the DSHR prototype and locked official executable paths');
const upstream = inspectDesktopArchive(join(official, '..', 'resources', 'app.asar'), archive => ({
  ...readLockedDesktopRelease(archive), desktopBuildCommit: archive.readJson('package.json').dshBuildCommit,
}));
const probe = fileURLToPath(new URL('embedded-sidebar-window.ps1', import.meta.url));
const root = mkdtempSync(resolve('target/embedded-sidebar-'));
const workspace = join(root, 'workspace');
const home = join(root, 'data');
const marker = join(workspace, 'terminal-io.txt');
const originalOutput = 'original-session-a-output';
const report = { upstream, root, platform: release(), samples: {}, windows: {}, documents: {}, shell: {} };
const sessions = ['sidebar-session-a', 'sidebar-session-b'];
mkdirSync(workspace, { recursive: true });
writeFileSync(join(workspace, 'sidebar-fixture.md'), '# Original sidebar fixture\n');
for (const [offset, id] of sessions.entries()) {
  const time = Date.now() - offset * 60_000;
  const directory = join(home, 'sessions', '--' + workspace.replace(/[:/\\]+/g, '-') + '--', id);
  mkdirSync(directory, { recursive: true });
  const records = [
    { type: 'session', version: 4, id, cwd: workspace, createdAt: time, isSeeded: false, delegationDepth: 0 },
    { type: 'turn/start', data: { turn: 1 } },
    { type: 'user/message', surfaceOp: 'append', data: {
      turn: 1, id: 'user', role: 'user', source: { kind: 'human' }, content: [{ type: 'text', text: id }],
    } },
    { type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } },
  ];
  writeFileSync(join(directory, 'session.v4.jsonl'), records.map((record, seq) =>
    JSON.stringify(seq === 0 ? record : { ...record, seq: seq - 1, time: time + seq })).join('\n') + '\n');
}

const listener = createServer().listen(0, '127.0.0.1');
await once(listener, 'listening');
const { port } = listener.address();
listener.close();
const app = spawn(desktop, [], {
  cwd: workspace,
  env: { ...process.env, DSHR_DESKTOP_HOME: home, DSHR_DESKTOP_DSH: official,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${port}` },
  stdio: ['ignore', 'pipe', 'pipe'],
});
app.stdout.pipe(createWriteStream(join(root, 'desktop-stdout.log')));
app.stderr.pipe(createWriteStream(join(root, 'desktop-stderr.log')));
const started = performance.now();
let socket;
let sequence = 0;
let lastInspection;

function native(action, ...args) {
  return execFileSync('pwsh', ['-NoProfile', '-File', probe, '-ProcessId', app.pid, '-Executable', desktop, '-Action', action, ...args], {
    encoding: 'utf8', windowsHide: true, timeout: 10_000, stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

async function eventually(check, description, timeout = 25_000) {
  const expires = Date.now() + timeout;
  let lastError;
  while (Date.now() < expires) {
    if (app.exitCode !== null) throw Error(`Desktop closed early with ${app.exitCode}`);
    try {
      const result = await check();
      if (result) return result;
    } catch (error) { lastError = error; }
    await wait(150);
  }
  throw Error(description, { cause: lastError });
}

function click(x, y) {
  native('click', '-X', x, '-Y', y);
}

function capture(name) {
  try { native('capture', '-CapturePath', join(root, name + '.png')); }
  catch (error) { console.error('Capture:', error.message); }
}

function sample(name) {
  const observed = JSON.parse(native('inspect'));
  report.windows[name] = observed.windows;
  report.samples[name] = {
    processCount: observed.processes.length,
    privateBytes: observed.processes.reduce((sum, process) => sum + process.privateBytes, 0),
    processes: observed.processes,
  };
  lastInspection = observed;
  return observed;
}

async function targets() {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(1500) });
  return (await response.json()).filter(target => target.type === 'page');
}

async function command(method, params = {}) {
  const id = ++sequence;
  const signal = AbortSignal.timeout(5000);
  socket.send(JSON.stringify({ id, method, params }));
  for (;;) {
    const [{ data }] = await once(socket, 'message', { signal });
    const reply = JSON.parse(data);
    if (reply.id === id) {
      assert.ok(!reply.error, JSON.stringify(reply.error));
      return reply.result;
    }
  }
}

async function evaluate(expression) {
  const response = await command('Runtime.evaluate', { expression, returnByValue: true });
  assert.ok(!response.exceptionDetails, response.exceptionDetails?.exception?.description);
  return response.result.value;
}

async function browserCapture(name) {
  const { data } = await command('Page.captureScreenshot', { format: 'png' });
  writeFileSync(join(root, name + '.png'), Buffer.from(data, 'base64'));
}

async function originalTab(selector) {
  return evaluate(`(() => {
    const target = document.querySelector(${JSON.stringify(selector)});
    return Boolean(target?.getClientRects().length && getComputedStyle(target).visibility === 'visible');
  })()`);
}

async function clickOriginal(selector, label) {
  await wait(350);
  const hit = await eventually(() => evaluate(`(() => {
    const targets = [...document.querySelectorAll(${JSON.stringify(selector)})];
    const element = targets.find(node => node.getClientRects().length
      && getComputedStyle(node).visibility === 'visible'
      && (${JSON.stringify(label ?? null)} === null || node.innerText.trim() === ${JSON.stringify(label ?? null)}));
    if (!element) return null;
    element.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
    const { x, y, width, height } = element.getBoundingClientRect();
    const point = { x: x + Math.min(width / 2, 40), y: y + height / 2 };
    return element.contains(document.elementFromPoint(point.x, point.y)) ? point : null;
  })()`), `Original control is missing or covered: ${selector} ${label ?? ''}`, 5000);
  await command('Input.dispatchMouseEvent', { type: 'mouseMoved', ...hit });
  for (const type of ['mousePressed', 'mouseReleased']) {
    await command('Input.dispatchMouseEvent', { type, ...hit, button: 'left', clickCount: 1 });
  }
}

function onlyChild(inspection, visible = true) {
  assert.equal(inspection.windows.length, 1, 'Only the GPUI main window should be visible');
  assert.equal(inspection.windows[0].views.length, 1, 'The main window must have exactly one WRY_WEBVIEW child');
  const [child] = inspection.windows[0].views;
  assert.equal(child.visible, visible);
  return child.handle;
}

function processAlive(pid) {
  try { process.kill(pid, 0); return true; }
  catch (error) {
    if (error.code === 'ESRCH') return false;
    throw error;
  }
}

async function typeTerminal(text) {
  await evaluate('document.querySelector("[data-sidebar-terminal] .xterm textarea").focus()');
  await command('Input.insertText', { text });
  await command('Input.dispatchKeyEvent', { type: 'rawKeyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
  await command('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
}

async function terminalOutput() {
  return evaluate('document.querySelector("[data-sidebar-terminal]")?.innerText ?? ""');
}

async function hasOutputLine(value) {
  return (await terminalOutput()).split('\n').some(line => line.trim() === value);
}

async function documentIdentity() {
  return evaluate('({ session: globalThis.__DSHR_SELECTED_SESSION__, timeOrigin: performance.timeOrigin })');
}

try {
  await eventually(() => { native('resize'); return true; }, 'No accessible GPUI window');
  await wait(650);
  capture('baseline');
  sample('baseline');
  const [sessionA, sessionB] = sessions;
  click(130, 464);
  await wait(500);
  capture('session-a');
  click(1265, 25);
  const page = await eventually(async () => (await targets()).find(item => item.url.startsWith('http://127.0.0.1:')), 'No embedded WebView2 page after opening the right sidebar');
  const endpoint = new URL(page.webSocketDebuggerUrl);
  assert.equal(endpoint.hostname, '127.0.0.1');
  assert.equal(endpoint.port, String(port));
  socket = new WebSocket(endpoint);
  await once(socket, 'open', { signal: AbortSignal.timeout(5000) });
  await eventually(async () => {
    // The fixture has its own profile. Acknowledge the original first-run dialog.
    await evaluate(`(() => {
      if (document.body?.innerText.includes('预览版说明')) {
        [...document.querySelectorAll('button')].find(b => b.textContent.trim() === '继续' && b.getClientRects().length)?.click();
      }
    })()`);
    return originalTab('[data-sidebar-right-guide-entry="terminal"]');
  }, 'Original Start tab did not become visible');
  await wait(600);
  report.controls = await evaluate(`[...document.querySelectorAll(
    '[data-sidebar-right-mode],[data-sidebar-right-toggle],[data-sidebar-right-guide-entry]'
  )].filter(node => node.getClientRects().length && getComputedStyle(node).visibility === 'visible')
    .map(node => ({
      label: node.getAttribute('aria-label'), entry: node.getAttribute('data-sidebar-right-guide-entry'),
      text: node.innerText, bounds: node.getBoundingClientRect().toJSON(),
    }))`);
  assert.ok(report.controls.some(control => control.entry === 'files' && control.text.startsWith('工作区文件')));
  assert.ok(report.controls.some(control => control.entry === 'terminal' && control.text.startsWith('新建终端')));
  assert.deepEqual(report.controls.filter(control => control.label).map(control => control.label), ['全屏', '收起右侧边栏']);
  await browserCapture('original-start');
  await clickOriginal('[data-sidebar-right-guide-entry="files"]');
  await eventually(() => originalTab('[data-files-path$="sidebar-fixture.md"]'), 'Original file tree did not become visible');
  report.documents.files = await documentIdentity();
  assert.equal(report.documents.files.session, sessionA);
  await wait(650);
  const child = onlyChild(sample('files'));
  await browserCapture('original-files');
  capture('main-files');
  await clickOriginal('[data-files-path$="sidebar-fixture.md"] button');
  await eventually(() => evaluate('document.body.innerText.includes("Original sidebar fixture")'), 'Original Markdown preview did not render');

  await clickOriginal('button[aria-label="新标签页"]');
  await eventually(() => originalTab('[data-sidebar-right-guide-entry="terminal"]'), 'New tab guide did not render');
  await clickOriginal('[data-sidebar-right-guide-entry="terminal"] button:not([aria-haspopup])');
  await eventually(() => originalTab('[data-sidebar-terminal] .xterm textarea'), 'Original terminal did not mount');
  await wait(650);
  const first = sample('terminal');
  assert.equal(onlyChild(first), child);
  report.documents.terminal = await documentIdentity();
  assert.deepEqual(report.documents.terminal, report.documents.files, 'Switching tabs unexpectedly replaced the document');
  const shells = first.processes.filter(process => /^(cmd|pwsh|powershell)$/i.test(process.name));
  assert.equal(shells.length, 1, 'Expected one owned terminal shell');
  report.shell.initial = shells[0];
  await typeTerminal(`set "DSHR_PROBE_A=${originalOutput}" & echo terminal-connected > "${marker}"`);
  await eventually(() => existsSync(marker) && readFileSync(marker, 'utf8').includes('terminal-connected'), 'Terminal command did not reach the shell');
  await typeTerminal('echo %DSHR_PROBE_A%');
  await eventually(() => hasOutputLine(originalOutput), 'Session A terminal did not show the output marker');
  report.shell.inputConfirmed = true;
  await browserCapture('original-terminal');
  await clickOriginal('[role="tab"]', '文件');
  await eventually(() => originalTab('[data-files-path$="sidebar-fixture.md"]'), 'Files did not return after terminal tab');
  const afterTab = sample('terminal-hidden-by-files');
  assert.equal(onlyChild(afterTab), child);
  report.shell.aliveAfterTabSwitch = afterTab.processes.some(p => p.pid === report.shell.initial.pid);
  assert.ok(report.shell.aliveAfterTabSwitch);
  await clickOriginal('[role="tab"]', 'cmd.exe');
  await eventually(() => originalTab('[data-sidebar-terminal] .xterm textarea'), 'Terminal did not return');
  const reopened = sample('terminal-reopened');
  assert.equal(onlyChild(reopened), child);
  assert.equal(reopened.processes.filter(p => /^(cmd|pwsh|powershell)$/i.test(p.name)).length, 1);
  assert.ok(reopened.processes.some(p => p.pid === report.shell.initial.pid));

  await clickOriginal('[data-sidebar-right-mode="fullscreen"]');
  await eventually(() => originalTab('[data-sidebar-right-mode="push"]'), 'Original exit fullscreen control did not render');
  const fullscreen = sample('sidebar-fullscreen');
  assert.equal(onlyChild(fullscreen), child);
  assert.ok(fullscreen.windows[0].views[0].width > reopened.windows[0].views[0].width);
  await browserCapture('original-fullscreen');
  await clickOriginal('[data-sidebar-right-mode="push"]');
  await eventually(() => originalTab('[data-sidebar-right-mode="fullscreen"]'), 'Original fullscreen control did not return');
  const docked = sample('sidebar-docked');
  assert.equal(onlyChild(docked), child);
  assert.equal(docked.windows[0].views[0].width, reopened.windows[0].views[0].width);

  await clickOriginal('[data-sidebar-right-toggle]');
  await wait(800);
  assert.equal(onlyChild(sample('sidebar-collapsed'), false), child);
  assert.ok(processAlive(report.shell.initial.pid));
  click(1265, 25);
  await eventually(() => originalTab('[data-sidebar-terminal] .xterm textarea'), 'Terminal did not return after collapsing the sidebar');

  click(130, 500);
  await eventually(async () => (await documentIdentity()).session === sessionB, 'The embedded page did not bind to session B');
  await eventually(() => originalTab('[data-sidebar-right-guide-entry="terminal"]'), 'Session B did not start at the Original guide');
  await clickOriginal('[data-sidebar-right-guide-entry="terminal"] button:not([aria-haspopup])');
  await eventually(() => originalTab('[data-sidebar-terminal] .xterm textarea'), 'The session B terminal did not render');
  await wait(1000);
  const switched = sample('session-b');
  assert.equal(onlyChild(switched), child);
  report.documents.sessionB = await documentIdentity();
  assert.notEqual(report.documents.sessionB.timeOrigin, report.documents.terminal.timeOrigin);
  assert.equal((await targets()).filter(item => item.url.startsWith('http://127.0.0.1:')).length, 1);
  report.shell.aliveAfterSessionSwitch = processAlive(report.shell.initial.pid);
  assert.equal(report.shell.aliveAfterSessionSwitch, false, 'The scoped WebView2 baseline should close A');
  report.shell.sessionB = switched.processes.filter(process => /^(cmd|pwsh|powershell)$/i.test(process.name)
    && process.pid !== report.shell.initial.pid);
  assert.equal(report.shell.sessionB.length, 1);
  assert.ok(!(await terminalOutput()).includes(originalOutput), 'Session B showed Session A terminal output');
  await typeTerminal('echo isolated-session-b-output');
  await eventually(() => hasOutputLine('isolated-session-b-output'), 'Session B terminal did not accept input');
  report.shell.outputIsolated = true;
  capture('main-session-b');
  await browserCapture('original-session-b');
  await wait(3500);
  assert.equal(onlyChild(sample('session-b-settled')), child);
  click(130, 464);
  await eventually(async () => (await documentIdentity()).session === sessionA, 'The embedded page did not return to session A');
  await eventually(() => originalTab('[data-sidebar-right-guide-entry="terminal"]'), 'Session A did not return to the Original guide');
  await clickOriginal('[data-sidebar-right-guide-entry="terminal"] button:not([aria-haspopup])');
  await eventually(() => originalTab('[data-sidebar-terminal] .xterm textarea'), 'A new terminal did not render in session A');
  assert.ok(!(await terminalOutput()).includes('isolated-session-b-output'), 'Session A showed Session B terminal output');
  const returned = sample('session-a-returned');
  assert.equal(onlyChild(returned), child);
  report.documents.sessionAReturned = await documentIdentity();
  assert.notEqual(report.documents.sessionAReturned.timeOrigin, report.documents.files.timeOrigin);
  assert.equal((await targets()).filter(item => item.url.startsWith('http://127.0.0.1:')).length, 1);
  report.shell.sessionAReturned = returned.processes.filter(process => /^(cmd|pwsh|powershell)$/i.test(process.name));
  assert.equal(report.shell.sessionAReturned.length, 1);
  const returnedPid = report.shell.sessionAReturned[0].pid;
  assert.notEqual(returnedPid, report.shell.initial.pid);
  assert.equal(await hasOutputLine(originalOutput), false);
  await browserCapture('original-terminal-reopened');
  capture('main-session-a-restored');
  await wait(3500);
  assert.equal(onlyChild(sample('session-a-returned-settled')), child);
  await evaluate('document.querySelector("[data-sidebar-terminal] .xterm textarea").focus()');
  await command('Input.dispatchKeyEvent', { type: 'rawKeyDown', key: 'w', code: 'KeyW', windowsVirtualKeyCode: 87, modifiers: 3 });
  await command('Input.dispatchKeyEvent', { type: 'keyUp', key: 'w', code: 'KeyW', windowsVirtualKeyCode: 87, modifiers: 3 });
  await eventually(() => !processAlive(returnedPid), 'Closing the A terminal tab did not stop its shell');
  assert.equal(processAlive(report.shell.sessionB[0].pid), false, 'The B shell remained after replacing its Host');
  report.shell.cleanedUpOnTabClose = true;
  native('close');
  if (app.exitCode === null) await once(app, 'exit', { signal: AbortSignal.timeout(8000) });
  for (let attempt = 0; attempt < 50 && (processAlive(report.shell.initial.pid) || processAlive(report.shell.sessionB[0].pid)); attempt++) {
    await wait(100);
  }
  assert.equal(processAlive(report.shell.initial.pid), false, 'The A shell survived desktop exit');
  assert.equal(processAlive(report.shell.sessionB[0].pid), false, 'The B shell survived desktop exit');
  report.shell.cleanedUpOnExit = true;
  report.passed = true;
} catch (error) {
  report.error = error.stack;
  report.lastInspection = lastInspection;
  capture('failure');
  if (socket?.readyState === WebSocket.OPEN) {
    await browserCapture('failure-browser').catch(() => {});
    report.body = await evaluate('document.body?.innerText?.slice(0, 2000)').catch(() => undefined);
    report.layout = await evaluate(`(() => {
      const root = document.getElementById('root');
      const frame = root?.querySelector('div:has(> [data-shell-bottom])');
      return {
        viewport: innerWidth, frameWidth: frame?.getBoundingClientRect().width, inert: root?.inert,
        requestedTab: globalThis.__DSHR_SIDEBAR_TAB__,
        panels: [...document.querySelectorAll('[data-sidebar-right-panel]')].map(node => ({
          mode: node.dataset.sidebarRightPanel, open: node.hasAttribute('data-sidebar-right-open'),
          width: node.getBoundingClientRect().width, visibility: getComputedStyle(node).visibility,
        })),
      };
    })()`).catch(() => undefined);
  }
  process.exitCode = 1;
  console.error(error);
} finally {
  report.elapsedMs = Math.round(performance.now() - started);
  writeFileSync(join(root, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(join(root, 'report.json'));
  socket?.close();
  if (app.exitCode === null) {
    try { native('close'); } catch { app.kill(); }
    if (app.exitCode === null) {
      const signal = AbortSignal.timeout(8000);
      await once(app, 'exit', { signal }).catch(() => app.kill());
    }
  }
}
