import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const executable = process.env.DSHR_DESKTOP_DSH || join(
  process.env.LOCALAPPDATA ?? '', 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe',
);
const archive = join(dirname(executable), 'resources', 'app.asar');
const bundle = fileURLToPath(new URL('react-approval.bundle.cjs', import.meta.url));

test('original approval Client ignores stale scopes and composition keys', { timeout: 10000 }, async t => {
  const child = spawn(executable, [bundle, archive], {
    env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  const death = once(child, 'exit');
  t.after(() => { if (child.exitCode === null) child.kill(); });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const send = value => child.stdin.write(JSON.stringify(value) + '\n');
  const next = async predicate => {
    for (;;) {
      const { done, value } = await lines.next();
      assert(!done, 'The renderer exited before the expected message');
      const result = JSON.parse(value);
      assert.notEqual(result.kind, 'error', result.text);
      if (predicate(result)) return result;
    }
  };
  const flatten = node => [node, ...node.children.flatMap(flatten)];
  const show = async (serial, session) => {
    send({ kind: 'show', serial, session, tool: 'write', reason: session, dark: true });
    const frame = await next(message => message.serial === serial && message.tree);
    const nodes = flatten(frame.tree);
    const details = nodes.find(node => node.role === 'details');
    const keyboard = nodes.find(node => node.events.includes('keyDown'));
    const allow = nodes.find(node => node.role === 'button'
      && flatten(node).some(child => child.text === '允许一次'));
    const reject = nodes.find(node => node.role === 'button'
      && flatten(node).some(child => child.text === '拒绝'));
    assert(details && keyboard && allow && reject);
    assert.notEqual(allow.style.backgroundColor, allow.style.color);
    return { serial, details, keyboard, allow, reject };
  };
  const key = (view, key, composing = false) => send({
    kind: 'event', event: 'keyDown', serial: view.serial,
    element: view.keyboard.id, focused: view.details.id, key, composing,
  });
  const a = await show(1, 'session-a');
  const b = await show(2, 'session-b');
  key(a, 'Enter');
  key(b, 'Enter', true);
  key(b, 'Escape', true);
  send({ kind: 'event', event: 'click', serial: b.serial, element: b.reject.id });
  assert.deepEqual(await next(message => message.kind === 'decision'),
    { kind: 'decision', serial: 2, decision: 'rejected' });
  const resumed = await show(3, 'session-a');
  key(resumed, 'Enter');
  assert.deepEqual(await next(message => message.kind === 'decision'),
    { kind: 'decision', serial: 3, decision: 'allowed-once' });
  child.stdin.end();
  const [code] = await death;
  assert.equal(code, 0);
});
