import assert from 'node:assert/strict';
import { test } from 'node:test';

import { nodes as flatten, startHostedWorker } from './react-test-worker.mjs';

test('original approval Client ignores stale scopes and composition keys', { timeout: 10000 }, async t => {
  const { send, next, close } = startHostedWorker(t, 'approval');
  const show = async (serial, session, detail) => {
    send({ kind: 'show', serial, session, tool: 'write', reason: session, detail, dark: true });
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
    return { serial, frame, details, keyboard, allow, reject };
  };
  const key = (view, key, composing = false) => send({
    kind: 'event', event: 'keyDown', serial: view.serial,
    element: view.keyboard.id, focused: view.details.id, key, composing,
  });
  const longReason = 'C:\\very\\long\\unbroken\\path\\' + 'segment_'.repeat(20) + 'target.txt';
  const longDetail = 'command --arg=' + 'x'.repeat(240);
  const a = await show(1, longReason, longDetail);
  assert.equal(a.frame.tree.style?.fullWidth, true, 'approval root should stretch to full composer width');
  assert.deepEqual(a.frame.tree.style?.padding, [0], 'approval root should clear stock side/vertical padding');
  const card = a.frame.tree.children?.[0];
  assert.ok(card, 'approval card should exist');
  for (const child of card.children ?? []) {
    if (child.style?.flexDirection === 'row' || child.style?.flexDirection === 'column') {
      assert.equal(child.style?.fullWidth, true, 'approval card flex child should stretch full width');
    }
  }
  const scrollBody = flatten(card).find(node => node.style?.scroll && node.style?.flexDirection === 'column');
  assert.ok(scrollBody, 'approval scroll body should exist');
  for (const child of scrollBody.children ?? []) {
    if (!child.portal && child.style?.position !== 'absolute') {
      assert.equal(child.style?.minWidth, 0, 'scroll body child must keep minWidth: 0 when flexNone is injected');
    }
  }
  const b = await show(2, 'session-b');
  key(a, 'Enter');
  key(b, 'Enter', true);
  key(b, 'Escape', true);
  send({ kind: 'event', event: 'click', serial: b.serial, element: b.reject.id });
  assert.deepEqual(await next(message => message.kind === 'invoke'),
    { kind: 'invoke', serial: 2, service: 'approval', method: 'decision', params: { decision: 'rejected' } });
  const resumed = await show(3, 'session-a');
  key(resumed, 'Enter');
  assert.deepEqual(await next(message => message.kind === 'invoke'),
    { kind: 'invoke', serial: 3, service: 'approval', method: 'decision', params: { decision: 'allowed-once' } });
  await close();
});
