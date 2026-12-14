import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { inspectDesktopArchive } from '../../../tools/dsh/desktop-asar.mjs';

export function nodes(node) {
  return node ? [node, ...node.children.flatMap(nodes)] : [];
}

const find = (frame, predicate) => nodes(frame.tree).find(predicate);

let embeddedFixture;
let release;
export function registryRelease() {
  const executable = process.env.DSHR_DESKTOP_DSH || join(
    process.env.LOCALAPPDATA ?? '', 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe',
  );
  release ??= inspectDesktopArchive(join(dirname(executable), 'resources', 'app.asar'),
    archive => archive.readJson('package.json').version);
  assert(['0.2.2-rc.5', '0.3.0-rc.1'].includes(release));
  return release === '0.3.0-rc.1';
}
export function useEmbeddedFixture(path) {
  embeddedFixture = path;
}

export function startHostedWorker(t, mode, bundle = fileURLToPath(new URL('./react-approval.bundle.cjs', import.meta.url))) {
  const executable = process.env.DSHR_DESKTOP_DSH || join(
    process.env.LOCALAPPDATA ?? '', 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe',
  );
  const archive = join(dirname(executable), 'resources', 'app.asar');
  const child = embeddedFixture ? spawn(embeddedFixture, ['embedded_client_fixture', '--ignored', '--nocapture', '--test-threads=1'], {
    windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'],
  }) : spawn(executable, mode ? [bundle, archive, mode] : [bundle, archive], {
    windowsHide: true, env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' }, stdio: ['pipe', 'pipe', 'inherit'],
  });
  if (embeddedFixture) child.stdin.write(mode + '\n');
  const exited = once(child, 'exit');
  t.after(() => { if (child.exitCode === null && child.signalCode === null) child.kill(); });
  const output = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const send = message => child.stdin.write(JSON.stringify({ serial: 1, ...message }) + '\n');

  async function next(predicate) {
    for (;;) {
      const { value, done } = await output.next();
      assert(!done, `${mode ?? 'Hosted React'} Worker closed before the expected message`);
      const offset = embeddedFixture ? value.indexOf('DSHR_FRAME ') : 0;
      if (offset < 0) continue;
      const message = JSON.parse(embeddedFixture ? value.slice(offset + 'DSHR_FRAME '.length) : value);
      assert.notEqual(message.kind, 'error', message.text);
      if (predicate(message)) return message;
    }
  }

  const event = (target, event, fields) => send({ kind: 'event', id: target.id, event, ...fields });
  const reply = (action, result) => send({ kind: 'reply', serial: action.serial, request: action.request, result });
  const locate = async predicate => find(await next(frame => find(frame, predicate)), predicate);
  const close = async () => {
    child.stdin.end();
    assert.deepEqual(await exited, [0, null]);
  };
  return { send, next, event, reply, find, locate, close };
}

export function workspaceSnapshot(overrides = {}) {
  return {
    canNavigate: true, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: [] },
    ...overrides,
  };
}

export function anchoredMenu(seat) {
  const root = frame => find(frame, node => node.seat === seat);
  const menu = frame => nodes(root(frame)).find(node => node.anchoredMenu);
  const trigger = frame => nodes(root(frame)).find(node => node.tag === 'button');
  const assertOpen = (frame, width, maxHeight, padding) => {
    const popup = menu(frame);
    const anchor = nodes(root(frame)).find(node => node.style.anchorName === popup?.style.positionAnchor);
    assert(anchor?.style.anchorName);
    assert(popup.portal);
    assert.equal(popup.role, 'focus');
    assert.equal(popup.style.width, width);
    assert.equal(popup.style.maxHeight, maxHeight);
    assert.equal(popup.style.scroll, true);
    assert.deepEqual(popup.style.padding, [padding]);
    assert.equal(popup.style.radius, 16);
    assert(popup.style.backgroundColor);
    assert.equal(popup.style.borderWidth, 0);
    assert.equal(trigger(frame).style.height, 28);
    assert.equal(trigger(frame).style.alignItems, 'center');
  };
  const dismissed = async (next, expectedFocus) => {
    let focused = expectedFocus === undefined;
    let closed = false;
    await next(message => {
      if (message.kind === 'focus' && message.id === expectedFocus) focused = true;
      if (message.kind === 'frame' && trigger(message) && !menu(message)) closed = true;
      return focused && closed;
    });
  };
  return { root, trigger, menu, assertOpen, dismissed };
}
