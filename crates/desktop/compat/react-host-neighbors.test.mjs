import assert from 'node:assert/strict';
import { mkdtemp, rmdir, unlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { bundleHostedClient } from './build-react-approval.mjs';

import { startHostedWorker } from './react-test-worker.mjs';

test('untouched Goal and attachment Clients submit native host events with only business callbacks', { timeout: 10000 }, async t => {
  const directory = await mkdtemp(join(tmpdir(), 'dshr-react-host-test-'));
  const worker = join(directory, 'worker.cjs');
  t.after(async () => {
    await unlink(worker).catch(error => { if (error.code !== 'ENOENT') throw error; });
    await rmdir(directory);
  });
  await bundleHostedClient('react-host-neighbors.fixture.mjs', worker);
  const { send, next, find: node, close } = startHostedWorker(t, undefined, worker);
  const button = (frame, label) => node(frame, n => n.tag === 'button' && n.label === label && !n.disabled);
  const event = (serial, target, event, fields = {}) => {
    assert(target);
    send({ kind: 'event', serial, id: target.id, event, ...fields });
  };

  send({ kind: 'show', serial: 1, surface: 'goal', dark: true });
  const goal = await next(frame => button(frame, 'action.pause'));
  assert.ok(node(goal, n => n.text === 'Original objective'));
  assert.ok(node(goal, n => n.tag === 'svg' && n.svg.includes('<path')));
  event(1, button(goal, 'action.pause'), 'key', { key: 'Enter' });
  await next(message => message.action === 'pause');
  const paused = await next(frame => button(frame, 'action.resume'));
  event(1, button(paused, 'action.resume'), 'click');
  await next(message => message.action === 'resume');
  const resumed = await next(frame => button(frame, 'action.pause'));
  event(1, button(resumed, 'action.edit'), 'click');
  const editor = node(await next(frame => node(frame, n => n.input?.value === 'Original objective')), n => n.input);
  assert.equal(editor.input.multiline, true);
  event(1, editor, 'change', { value: '  Updated objective  ' });
  await next(frame => node(frame, n => n.input?.value === '  Updated objective  '));
  event(1, editor, 'key', { key: 'Enter', composing: true });
  event(1, editor, 'key', { key: 'Escape' });
  const cancelled = await next(frame => button(frame, 'action.edit'));
  assert.ok(node(cancelled, n => n.text === 'Original objective'));
  event(1, button(cancelled, 'action.edit'), 'click');
  const secondEditor = node(await next(frame => node(frame, n => n.input?.value === 'Original objective')), n => n.input);
  event(1, secondEditor, 'change', { value: '  Updated objective  ' });
  await next(frame => node(frame, n => n.input?.value === '  Updated objective  '));
  event(1, secondEditor, 'key', { key: 'Enter' });
  assert.deepEqual((await next(message => message.action === 'edit')).changed, { objective: 'Updated objective' });

  send({ kind: 'show', serial: 2, surface: 'attachments', dark: false });
  const attachments = await next(frame => frame.serial === 2 && button(frame, 'file.retry:error.txt'));
  assert.ok(node(attachments, n => n.text === 'TXT 1.5KB'));
  assert.ok(node(attachments, n => n.style?.widthFraction === 0.5));
  event(1, button(resumed, 'action.pause'), 'click');
  event(2, button(attachments, 'file.retry:error.txt'), 'click');
  assert.deepEqual(await next(message => message.kind === 'file' || message.serial === 1),
    { kind: 'file', serial: 2, action: 'retry', id: 'error' });
  const ready = await next(frame => frame.serial === 2 && button(frame, 'file.remove:error.txt')
    && !button(frame, 'file.retry:error.txt'));
  event(2, button(ready, 'file.remove:error.txt'), 'key', { key: ' ' });
  assert.deepEqual(await next(message => message.kind === 'file'),
    { kind: 'file', serial: 2, action: 'remove', id: 'error' });
  await next(frame => frame.serial === 2 && button(frame, 'file.remove:ready.txt') && !node(frame, n => n.text === 'error.txt'));
  send({ kind: 'show', serial: 3, surface: 'controls' });
  const tree = await next(frame => frame.serial === 3 && frame.tree);
  const [first, second, disabled] = ['first', 'second', 'disabled'].map(label => node(tree, n => n.label === label));
  assert.equal(disabled.disabled, true);
  assert.equal(first.style.minWidth, 20);
  assert.equal(first.style.maxWidth, 360);
  assert.equal(first.style.width, 31);
  assert.equal(first.style.height, 26);
  assert.equal(first.style.color, 0x012345ff);
  assert.equal(first.style.hoverTextColor, 0x123456ff);
  event(3, first, 'key', { key: 'Escape' });
  event(3, second, 'key', { key: 'Escape' });
  assert.deepEqual(await next(m => m.kind === 'received'), { kind: 'received', type: 'document', serial: 3, target: second.id });
  event(3, first, 'pointerDown');
  event(3, second, 'pointerUp');
  event(3, second, 'pointerMove');
  event(3, disabled, 'key', { key: 'Enter' });
  event(3, first, 'key', { key: 'Enter', composing: true });
  event(3, first, 'key', { key: 'Enter', shift: true });
  event(3, second, 'key', { key: ' ' });
  for (const [type, target] of [['pointerup', first], ['pointermove', second], ['click', second]]) {
    assert.deepEqual(await next(m => m.kind === 'received'), { kind: 'received', serial: 3, type, target: target.id });
  }
  event(3, first, 'pointerDown');
  send({ kind: 'window', serial: 3, active: false });
  event(3, second, 'pointerUp');
  assert.deepEqual(await next(m => m.kind === 'received'), { kind: 'received', type: 'pointerup', serial: 3, target: second.id });
  await close();
});
