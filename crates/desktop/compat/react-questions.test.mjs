import assert from 'node:assert/strict';
import { test } from 'node:test';

import { nodes as flatten, startHostedWorker } from './react-test-worker.mjs';

test('original plan review and question Clients keep decisions in their owning request', { timeout: 10000 }, async t => {
  const { send, next: nextMessage, close } = startHostedWorker(t, 'questions');
  const next = (serial, predicate) => nextMessage(event => event.serial === serial && predicate(event));
  const button = (frame, text, enabled = true) => flatten(frame.tree).find(node =>
    node.tag === 'button' && (!enabled || !node.disabled)
    && (node.label === text || flatten(node).some(child => child.text === text)));
  const event = (serial, node, event, fields = {}) => {
    assert(node);
    send({ kind: 'event', serial, id: node.id, event, ...fields });
  };
  const plan = { kind: 'show', session: 'plan-session', dark: false, plan: true, preview: true,
    title: 'Plan heading', description: 'Plan summary', markdown: '# Plan heading\n\nAll the details.',
    request: { callId: 'plan-call', questions: [{ id: 'plan-review', question: 'Approve?',
      detail: '# Plan heading\n\nAll the details.', options: [{ label: 'Approve' }, { label: 'Keep planning' }],
      intent: { kind: 'plan-review', approve: 'Approve', callId: 'plan-call' } }] } };
  send({ ...plan, serial: 1 });
  const planFrame = await next(1, frame => button(frame, '同意执行'));
  t.diagnostic('Plan review rendered');
  assert.ok(flatten(planFrame.tree).some(node => node.text === 'Plan heading'));
  event(1, button(planFrame, '查看全文'), 'click');
  const preview = await next(1, frame => flatten(frame.tree).some(node => node.markdown === plan.markdown));
  t.diagnostic('Original plan preview rendered');
  event(1, button(preview, '关闭计划预览'), 'click');
  const closedPreview = await next(1, frame => button(frame, '同意执行') && !button(frame, '关闭计划预览'));
  event(1, button(closedPreview, '同意执行'), 'click');
  assert.deepEqual((await next(1, frame => frame.kind === 'invoke' && frame.method === 'answer')).params.answers,
    [{ id: 'plan-review', selected: ['Approve'] }]);
  send({ ...plan, serial: 2 });
  const discuss = await next(2, frame => button(frame, '要求修改'));
  event(2, button(discuss, '要求修改'), 'click');
  await next(2, frame => frame.kind === 'invoke' && frame.method === 'cancel');
  t.diagnostic('Both original plan actions resolved');

  const question = { kind: 'show', session: 'question-session', dark: true,
    request: { callId: 'question-call', keyed: true, remainingMs: 2400,
      questions: [{ id: 'first', question: 'Which items?', multiSelect: true,
        options: [{ label: 'Alpha' }, { label: 'Beta' }] }, { id: 'second', question: 'Any details?' }] } };
  send({ ...question, serial: 3 });
  const first = await next(3, frame => button(frame, 'Alpha'));
  assert.ok(flatten(first.tree).some(node => node.text === '1 / 2'));
  assert.ok(flatten(button(first, 'Alpha')).some(node => node.text === 'Alpha'));
  t.diagnostic('Foreground question rendered');
  event(2, button(discuss, '同意执行'), 'click');
  event(3, button(first, 'Alpha'), 'click');
  await next(3, frame => frame.kind === 'invoke' && frame.method === 'draft' && frame.params.progress.drafts[0].selected[0] === 'Alpha');
  for (const [viewportWidth, inlinePadding] of [[720, 6], [960, 12]]) {
    send({ kind: 'viewport', serial: 3, viewportWidth });
    const resized = await next(3, frame => button(frame, 'Alpha')?.style.padding?.[1] === inlinePadding
      && button(frame, 'Alpha')?.selected);
    assert.equal(button(resized, 'Beta').id, button(first, 'Beta').id);
  }
  event(3, button(first, 'Beta'), 'key', { key: ' ' });
  const draft = await next(3, frame => frame.kind === 'invoke' && frame.method === 'draft' && frame.params.progress.drafts[0].selected.length === 2);
  t.diagnostic('Multi-select worked with mouse and keyboard');
  assert.equal(draft.params.progress.wait, 'editing');
  event(3, button(first, '下一题', false), 'click');
  const second = await next(3, frame => flatten(frame.tree).some(node => node.text === 'Any details?'));
  t.diagnostic('Paginated to the second question');
  const field = flatten(second.tree).find(node => node.tag === 'textarea');
  event(3, field, 'change', { value: '示例答复' });
  const edited = await next(3, frame => frame.kind === 'invoke' && frame.method === 'draft' && frame.params.progress.drafts[1].custom === '示例答复');
  t.diagnostic('Native edit stored in original draft');
  event(3, field, 'key', { key: 'Enter', composing: true });
  send({ kind: 'hide' });

  const continued = structuredClone(question);
  delete continued.request.remainingMs;
  send({ ...continued, serial: 4, continued: true, progress: edited.params.progress });
  const restored = await next(4, frame => button(frame, '提交') && flatten(frame.tree).some(node => node.input?.value === '示例答复'));
  t.diagnostic('Continued question restored original draft');
  event(4, button(restored, '提交'), 'click');
  const answer = await next(4, frame => frame.kind === 'invoke' && frame.method === 'answer');
  assert.equal(answer.service, 'questions');
  assert.equal(answer.request, 1);
  assert.deepEqual(answer.params.answers, [
    { id: 'first', selected: ['Alpha', 'Beta'] }, { id: 'second', selected: [], custom: '示例答复' },
  ]);
  send({ kind: 'reply', serial: 4, request: answer.request, result: { accepted: true } });
  await next(4, frame => frame.kind === 'invoke' && frame.method === 'dismiss');

  send({ ...question, serial: 5, request: { ...question.request, remainingMs: 100 } });
  const timed = await next(5, frame => button(frame, 'Alpha'));
  event(5, button(timed, 'Alpha'), 'focus');
  await next(5, frame => flatten(frame.tree).some(node => node.text?.includes('已暂停')));
  send({ kind: 'window', serial: 5, active: false });
  await next(5, frame => frame.kind === 'invoke' && frame.method === 'expire');

  const blocking = { ...question, request: { callId: 'blocking-call', keyed: false,
    questions: [{ id: 'note', question: 'Any remaining notes?' }] } };
  send({ ...blocking, serial: 6 });
  const blockingFrame = await next(6, frame => flatten(frame.tree).some(node => node.tag === 'textarea'));
  event(6, flatten(blockingFrame.tree).find(node => node.tag === 'textarea'), 'change', { value: '切回后保留' });
  const blockingDraft = await next(6, frame => frame.kind === 'invoke' && frame.method === 'draft' && frame.params.progress.drafts[0].custom === '切回后保留');
  send({ kind: 'hide' });
  send({ ...blocking, serial: 7, session: 'other-session' });
  const neighbor = await next(7, frame => flatten(frame.tree).some(node => node.tag === 'textarea'));
  assert.equal(flatten(neighbor.tree).find(node => node.tag === 'textarea').input.value, '');
  send({ ...blocking, serial: 8, progress: blockingDraft.params.progress });
  const returned = await next(8, frame => flatten(frame.tree).some(node => node.input?.value === '切回后保留'));
  event(8, button(returned, '提交'), 'click');
  assert.deepEqual((await next(8, frame => frame.kind === 'invoke' && frame.method === 'answer')).params.answers,
    [{ id: 'note', selected: [], custom: '切回后保留' }]);
  await close();
});
