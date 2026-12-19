import assert from 'node:assert/strict';
import { test } from 'node:test';
import { nodes as flatten, startHostedWorker } from './react-test-worker.mjs';

test('composer primary button preserves DSH fill, hover and sending opacity', { timeout: 12000 }, async t => {
  const { send, next, find, close } = startHostedWorker(t, 'composer');
  let serial = 0;
  for (const dark of [true, false]) {
    for (const [label, state, opacity] of [
      ['发送消息', { draft: '' }, 0.4], ['发送消息', { draft: 'test' }, 1],
      ['正在发送消息', { draft: 'test', submitting: true }, 1], ['停止生成', { draft: '', running: true }, 1],
    ]) {
      const bar = { enabled: true, acceptsFiles: true, busyEnter: 'queue', ...state };
      send({ kind: 'show', serial: ++serial, session: 'buttons', dark, snapshot: { bar, attachments: [], uploads: {} } });
      const frame = await next(f => f.serial === serial && find(f, n => n.nativeSlot === 'model'));
      const button = find(frame, n => n.tag === 'button' && n.label === label);
      assert.ok(button, label);
      assert.equal(button.style.backgroundColor, dark ? 0x7aaaffff : 0x4176e6ff);
      assert.equal(button.style.hoverColor, button.disabled ? undefined : (dark ? 0x4176e6ff : 0x7aaaffff));
      assert.equal(button.style.color, 0xffffffff);
      assert.equal(button.style.opacity ?? 1, opacity);
    }
  }
  await close();
});

test('composer Worker connects the stock seats, drag events, image portal and rail geometry', { timeout: 12000 }, async t => {
  const { send, next, event, find, locate: node, close } = startHostedWorker(t, 'composer');

  const goal = { id: 'g1', revision: 8, phase: 'active', activation: 'armed', objective: 'Original test objective' };
  const snapshot = { goal, canAcceptDrop: true, uploads: { img: { status: 'ready' } }, attachments: [
    { id: 'img', file: { name: 'blocks.png', size: 128 }, kind: 'image', previewUrl: 'dshr-attachment:img' },
  ] };
  send({ kind: 'show', snapshot });
  const initial = await next(frame => find(frame, n => n.style?.horizontalScroll));
  assert(find(initial, n => n.seat === 'goal'));
  assert(find(initial, n => n.seat === 'attachments'));
  const rail = find(initial, n => n.style?.horizontalScroll);
  const thumbnail = find(initial, n => n.tag === 'button' && n.children.some(child => child.tag === 'img'));
  assert.equal(thumbnail.children[0].image.source, 'dshr-attachment:img');

  event(rail, 'geometry', { left: 0, width: 600, viewport: 300 });
  const right = await node(n => n.label === '向右滚动附件');
  event(right, 'click');
  assert.deepEqual((await next(m => m.kind === 'scroll')).horizontal, { delta: 236 });
  event(rail, 'geometry', { left: 236, width: 600, viewport: 300 });
  const left = await node(n => n.label === '向左滚动附件');
  event(left, 'click');
  assert.deepEqual((await next(m => m.kind === 'scroll')).horizontal, { delta: -236 });
  event(rail, 'wheel', { deltaX: 0, deltaY: 100 });
  assert.deepEqual((await next(m => m.kind === 'scroll')).horizontal, { delta: 60 });

  const expanded = { ...snapshot, attachments: [...snapshot.attachments,
    { id: 'added', file: { name: 'added.txt', size: 24 }, kind: 'file' }],
    uploads: { ...snapshot.uploads, added: { status: 'ready' } } };
  send({ kind: 'update', snapshot: expanded });
  assert.deepEqual((await next(m => m.kind === 'scroll')).horizontal, { left: 300, end: true });
  event(rail, 'geometry', { left: 570, width: 870, viewport: 300 });
  await next(frame => frame.kind === 'frame' && !find(frame, n => n.label === '向右滚动附件'));

  event(thumbnail, 'click');
  const dialog = await node(n => n.portal && n.domRole === 'dialog');
  assert(find({ tree: dialog }, n => n.image?.fit === 'contain' && n.image.source === 'dshr-attachment:img'));
  event(dialog, 'key', { key: 'Escape' });
  await next(frame => frame.kind === 'frame' && !find(frame, n => n.domRole === 'dialog'));

  const files = [{ nativeIndex: 0, name: 'native.txt' }];
  send({ kind: 'fileDrag', phase: 'dragenter' });
  const dropOverlay = await node(n => n.portal);
  const illustration = find({ tree: dropOverlay }, n => n.svg?.includes('<path'));
  assert(illustration);
  assert.equal(typeof illustration.style.width, 'number');
  assert.equal(typeof illustration.style.height, 'number');
  send({ kind: 'fileDrag', phase: 'dragleave' });
  await next(frame => frame.kind === 'frame' && !find(frame, n => n.portal));
  send({ kind: 'fileDrag', phase: 'dragenter' });
  await node(n => n.portal);
  send({ kind: 'fileDrag', phase: 'drop', token: 5, files });
  assert.deepEqual(await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'dropResult'),
    { kind: 'invoke', serial: 1, service: 'composer', method: 'dropResult', params: { token: 5, indices: [0] } });
  send({ kind: 'update', snapshot: { ...snapshot, canAcceptDrop: false } });
  send({ kind: 'fileDrag', phase: 'dragenter' });
  const blocked = await node(n => n.text === '当前无法添加附件');
  assert(blocked);
  send({ kind: 'fileDrag', phase: 'drop', token: 6, files });
  assert.deepEqual((await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'dropResult' && m.params.token === 6)).params.indices, []);

  const pause = find(initial, n => n.label === '暂停目标');
  event(pause, 'key', { key: 'Enter' });
  const mutation = await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'goal');
  assert.deepEqual(mutation.params.action, { operation: 'pause', target: { id: 'g1', revision: 8 } });
  send({ kind: 'update', snapshot: { ...snapshot, goal: { ...goal, phase: 'paused', revision: 9 } } });
  send({ kind: 'reply', request: mutation.request, result: { ok: true } });
  await node(n => n.label === '继续目标' || n.label === '恢复目标');

  send({ kind: 'update', snapshot: { ...snapshot, plan: { active: true, pending: false }, planLocked: true } });
  await node(n => n.label === '计划模式已开启，按下关闭' && n.disabled);
  send({ kind: 'update', snapshot: { ...snapshot, plan: { active: true, pending: false } } });
  const plan = await node(n => n.label === '计划模式已开启，按下关闭' && !n.disabled);
  assert.equal(flatten(plan).filter(n => n.svg).length, 1);
  event(plan, 'click');
  const exit = await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'planExit');
  await node(n => n.label === '计划模式已开启，按下关闭' && n.disabled);
  send({ kind: 'reply', request: exit.request, result: { ok: true, value: {} } });
  send({ kind: 'update', snapshot });
  await next(frame => frame.kind === 'frame' && !find(frame, n => n.label === '计划模式已开启，按下关闭'));

  const todos = [{ content: 'Inspect fixture', status: 'in_progress' }];
  const row = { id: 'q1', source: { kind: 'user', rpcId: 'request1' },
    content: [{ type: 'text', text: 'Original  queued\ntext' }] };
  const queue = { rows: [], pending: [{ requestId: 'request1', placement: 'queued',
    attachments: [], text: row.content[0].text }], running: true, mutable: true };
  const docks = { ...snapshot, goal: null, todos, queue };
  send({ kind: 'update', snapshot: docks });
  const pending = await next(frame => find(frame, n => n.text === '发送中…') && find(frame, n => n.text === '1 进行中'));
  assert(find(pending, n => n.label === '编辑排队消息' && n.disabled));
  const queueText = frame => flatten(find(frame, n => n.seat === 'queue')).flatMap(n => n.text ?? []).join('');
  assert.match(queueText(pending), /Original queued text/);
  event(find(pending, n => n.tag === 'button' && flatten(n).some(c => c.text === '任务')), 'click');
  await node(n => n.domRole === 'img' && n.label === '进行中');
  const completed = [{ ...todos[0], status: 'completed' }];
  const committed = { ...docks, todos: completed, queue: { ...queue, rows: [row] } };
  send({ kind: 'update', snapshot: committed });
  const ready = await next(frame => find(frame, n => n.label === '编辑排队消息' && !n.disabled));
  assert(find(ready, n => n.domRole === 'img' && n.label === '已完成'));
  assert(!find(ready, n => n.text === '发送中…'));
  event(find(ready, n => n.label === '编辑排队消息'), 'click');
  const editor = await node(n => n.input?.value === row.content[0].text);
  event(editor, 'change', { value: 'Changed\nqueued text' });
  await node(n => n.input?.value === 'Changed\nqueued text');
  event(editor, 'key', { key: 'Enter', composing: true });
  event(editor, 'key', { key: 'Enter' });
  const rejected = await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'queue');
  assert.deepEqual(rejected.params.action, { kind: 'edit', content: [{ type: 'text', text: 'Changed\nqueued text' }] });
  send({ kind: 'reply', request: rejected.request, result: { ok: false } });
  assert.match((await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'queueNotice')).params.text, /编辑失败/);
  const save = await node(n => n.label === '保存排队消息' && !n.disabled);
  event(save, 'click');
  const edit = await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'queue');
  assert.equal(edit.params.id, 'q1');
  send({ kind: 'update', snapshot: { ...committed, queue: { ...committed.queue, pending: [],
    rows: [{ ...row, content: edit.params.action.content }] } } });
  send({ kind: 'reply', request: edit.request, result: { ok: true } });
  await next(frame => queueText(frame).includes('Changed queued text') && !find(frame, n => n.input));

  const bar = { draft: '保留中文草稿', enabled: true, acceptsFiles: true, busyEnter: 'queue',
    context: { pressure: { projectedTokens: 3200, contextWindow: 12800 },
      breakdown: { systemTokens: 1000, toolsTokens: 600, messageTokens: 1600 } } };
  const draftDecorations = [{ id: 41, label: '资料 文件.md', mention: '@"资料 文件.md"', appearance: 'file' },
    { id: 44, quote: '第一段 🐈\n第二段', markdown: '> 第一段 🐈\n> 第二段' },
    { id: 42, label: '工作会话', mention: '@[工作会话](dsh-session:Im9uZSI)', appearance: 'session' },
    { id: 43, label: 'notes/', mention: '@notes/', appearance: 'folder' }];
  send({ kind: 'show', session: 'bar-fixture', snapshot: { ...snapshot, bar, draftDecorations } });
  const hosted = await next(frame => find(frame, n => n.nativeSlot === 'draft'));
  assert(find(hosted, n => n.nativeSlot === 'model'));
  assert.equal(find(hosted, n => n.nativeSlot === 'statistics').style.minHeight, 22);
  assert(find(hosted, n => n.image?.source === 'dshr-attachment:img'));
  const fileChip = find(hosted, n => n.seat === 'draft-reference-41');
  assert(flatten(fileChip).some(n => n.text === '资料 文件.md'));
  assert.equal(flatten(fileChip).filter(n => n.svg).length, 1);
  assert(flatten(fileChip).some(n => n.style?.maxWidth === 240));
  assert(flatten(find(hosted, n => n.seat === 'draft-reference-42')).some(n => n.text === '工作会话'));
  assert(flatten(find(hosted, n => n.seat === 'draft-reference-43')).some(n => n.text === 'notes/'));
  const quote = find(hosted, n => n.seat === 'draft-reference-44');
  assert(flatten(quote).some(n => n.text === '第一段 🐈 第二段'));
  event(flatten(quote).find(n => n.label === '移除引用'), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'invoke' && frame.service === 'composer' && frame.method === 'removeDraftQuote'), {
    serial: 1, kind: 'invoke', service: 'composer', method: 'removeDraftQuote', params: { id: 44 },
  });
  const meter = find(hosted, n => n.tag === 'button' && n.label?.includes('25%'));
  assert(meter && flatten(meter).some(n => n.svg?.includes('stroke-dasharray')));
  event(meter, 'click');
  const context = await node(n => n.portal && n.domRole === 'dialog');
  assert(context.style.positionAnchor);
  assert(flatten(context).some(n => n.text?.includes('3.2K')));
  event(context, 'key', { key: 'Escape' });
  const contextClosed = await next(frame => frame.kind === 'frame' && !find(frame, n => n.domRole === 'dialog'));
  const submission = find(contextClosed, n => n.tag === 'button' && n.label === '发送消息');
  assert(submission && !submission.disabled);
  event(submission, 'click');
  assert.deepEqual(await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'barAction'), {
    serial: 1, kind: 'invoke', service: 'composer', method: 'barAction',
    params: { operation: 'submit', mode: 'queue', draft: bar.draft },
  });
  send({ kind: 'update', snapshot: { ...snapshot, bar } });
  await next(frame => frame.kind === 'frame' && !find(frame, n => n.seat === 'draft-reference-41'));
  send({ kind: 'fileDrag', phase: 'drop', token: 7, files });
  assert.deepEqual((await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'dropResult' && m.params.token === 7)).params.indices, [0]);

  await close();
});
