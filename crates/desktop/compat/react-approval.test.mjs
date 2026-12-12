import assert from 'node:assert/strict';
import { test } from 'node:test';

import { nodes as flatten, startHostedWorker } from './react-test-worker.mjs';

test('original approval Client ignores stale scopes and composition keys', { timeout: 10000 }, async t => {
  const { send, next, close } = startHostedWorker(t, 'approval');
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
  await close();
});
