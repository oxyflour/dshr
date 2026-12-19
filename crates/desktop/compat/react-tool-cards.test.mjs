import assert from 'node:assert/strict';
import { test } from 'node:test';

import { nodes as flatten, registryRelease, startHostedWorker } from './react-test-worker.mjs';

async function expandProgram(next, event, key, serial) {
  const frame = await next(frame => frame.key === key && frame.serial === serial);
  const rows = flatten(frame.tree).filter(node => node.tag === 'button' && node.events.includes('click'));
  assert.equal(rows.length, 1, 'only the program disclosure is visible before expansion');
  const [row] = rows;
  event(row, 'click', { serial });
}

const toolServices = new Set(['tools', 'cordis', 'fileMenu', 'filePreview', 'quote', 'feedback']);
const toolKindAliases = {
  'fileMenu:request': 'fileMenuRequest',
  'fileMenu:notice': 'fileMenuNotice',
  'fileMenu:dismissed': 'fileMenuDismissed',
  'filePreview:request': 'filePreviewRequest',
  'filePreview:close': 'filePreviewClose',
  'quote:insert': 'quoteInsert',
  'quote:dismiss': 'quoteDismiss',
  'feedback:request': 'feedbackRequest',
  'cordis:inventoryRequest': 'cordisInventoryRequest',
  'cordis:projections': 'cordisProjections',
  'cordis:themeSettings': 'cordisThemeSettings',
  'cordis:clientLoaded': 'cordisClientLoaded',
  'cordis:clientInvoke': 'cordisClientInvoke',
  'cordis:clientResume': 'cordisClientResume',
};
function startTranscriptWorker(t, mode = 'tools') {
  const worker = startHostedWorker(t, mode);
  const decode = message => {
    if (message.kind !== 'invoke') return message;
    assert.ok(mode === 'trajectory' ? message.service === 'trajectory' : toolServices.has(message.service),
      `unexpected ${mode} service: ${message.service}`);
    const request = message.request === undefined ? {} : { request: message.request };
    const kind = toolKindAliases[`${message.service}:${message.method}`] ?? message.method;
    return { kind, serial: message.serial, ...request, ...message.params };
  };
  const nodes = frame => flatten(frame.tree);
  const has = (frame, text) => nodes(frame).some(node => node.text?.includes(text));
  return { ...worker, next: async predicate => decode(await worker.next(m => predicate(decode(m)))), has, nodes };
}

test('stock Chat flow echoes a submitted draft before its live status and retires the echo on admission', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, event, close } = startTranscriptWorker(t);
  const key = 'chat.running-status';
  const digest = 'sha256:' + '9'.repeat(64);
  const preview = 'dshr-tool-image:' + digest;
  const pendingSubmission = {
    requestId: 'native-request', placement: 'transcript', text: '内容第一行\n内容第二行', time: Date.now(),
    attachments: [
      { type: 'file', value: { name: 'notes.txt', bytes: 2048 } },
      { type: 'image', value: { name: 'sample.png', previewUrl: preview, width: 48, height: 32 } },
    ],
  };
  const put = (serial, pending, running = true) => send({
    kind: 'upsert', serial, card: { key, runningStatus: running ? { running: true } : null, pendingInputs: pending ? [pending] : [] },
  });
  const echo = frame => nodes(frame).find(node => node.seat?.startsWith('chat.submission-echo:'));
  const title = '内容第一行';
  send({ kind: 'show', session: 'sender', workspace: 'C:/workspace' });
  put(1, pendingSubmission);
  let frame = await next(frame => frame.key === key && echo(frame) && nodes(frame).some(node => node.image?.source === preview));
  assert.equal(frame.tree.children[0].seat, 'chat.submission-echo:native-request');
  assert.equal(frame.tree.children[1].seat, 'chat.running-status.row');
  assert(has({ tree: echo(frame) }, title));
  assert(has({ tree: echo(frame) }, '内容第二行'));
  assert(has({ tree: echo(frame) }, 'notes.txt'));
  const copy = nodes({ tree: echo(frame) }).find(node => node.label === '复制');
  assert(copy);
  event(copy, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'copy'), { kind: 'copy', serial: 1, text: pendingSubmission.text });
  assert(has(frame, '深度求索中'));

  put(1, null);
  frame = await next(frame => frame.key === key && !echo(frame));
  assert(has(frame, '深度求索中'));
  send({ kind: 'upsert', card: { key: 'committed-user', content: [{ type: 'text', text: pendingSubmission.text }] } });
  assert(has(await next(frame => frame.key === 'committed-user'), title));

  send({ kind: 'show', serial: 2, session: 'neighbor', workspace: 'C:/workspace' });
  put(1, pendingSubmission);
  put(2, { ...pendingSubmission, requestId: 'neighbor', text: '', attachments: pendingSubmission.attachments }, false);
  frame = await next(frame => frame.serial === 2 && frame.key === key && echo(frame));
  assert.equal(echo(frame).seat, 'chat.submission-echo:neighbor');
  assert(!has(frame, title));
  assert(has(frame, 'notes.txt'));
  assert(!nodes(frame).some(node => node.seat === 'chat.running-status.row'));
  await close();
});

test('stock Chat flow orders local and accepted steering below running status in the owning session', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, close } = startTranscriptWorker(t);
  const key = 'chat.running-status';
  const seat = id => 'chat.submission-echo:' + id;
  const running = 'chat.running-status.row';
  const seats = frame => frame.tree?.children.map(node => node.seat);
  const put = (serial, tailRevision, pendingInputs) => send({ kind: 'upsert', serial, card: {
    key, runningStatus: { running: true }, pendingInputs, tailRevision,
  } });
  const initial = { requestId: 'new-turn', placement: 'transcript', text: '第一条',
    time: Date.now(), attachments: [] };
  const local = { requestId: 'inject', placement: 'steering', text: '先检查这个',
    time: Date.now(), attachments: [] };
  const accepted = { id: 'inject', source: { kind: 'user' }, content: [{ type: 'text', text: '先检查这个' }] };
  const file = { id: 'other-remote', source: { kind: 'user' }, content: [
    { type: 'file', attachment: { name: 'input.txt', bytes: 200 } },
  ] };
  send({ kind: 'show', session: 'first', workspace: 'C:/workspace' });
  put(1, 1, [initial, local]);
  let frame = await next(frame => frame.key === key && seats(frame)?.includes(seat('inject')));
  assert.deepEqual(seats(frame), [seat('new-turn'), running, seat('inject')]);
  assert(has(frame, '先检查这个'));
  put(1, 2, [accepted, file]);
  frame = await next(frame => frame.key === key && seats(frame)?.includes(seat('other-remote')));
  assert.deepEqual(seats(frame), [running, seat('inject'), seat('other-remote')]);
  assert.equal(frame.tree.nativeSlot, '2');
  assert.equal(nodes(frame).filter(node => node.text === '先检查这个').length, 1);
  assert(has(frame, 'input.txt'));
  put(1, 3, []);
  frame = await next(frame => frame.key === key && frame.tree.nativeSlot === '3');
  assert.deepEqual(seats(frame), [running]);

  send({ kind: 'show', serial: 2, session: 'second', workspace: 'C:/workspace' });
  put(1, 4, [accepted, file]);
  put(2, 1, []);
  frame = await next(frame => frame.serial === 2 && frame.key === key);
  assert.deepEqual(seats(frame), [running]);
  await close();
});

test('stock ChatView renders the return-to-bottom button only while reading history', { timeout: 12000 }, async t => {
  const { send, next, nodes, event, close } = startTranscriptWorker(t);
  const key = 'chat.return-to-bottom';
  const seat = 'conversation.chat.return-to-bottom.button';
  const button = frame => frame.key === key && nodes(frame).find(node => node.seat === seat);
  const show = (serial, session) => send({ kind: 'show', serial, session, workspace: 'C:/workspace' });
  const put = (serial, position) => send({ kind: 'upsert', serial, card: { key, latestControl: { position } } });
  const history = { anchorKey: 'history', anchorTop: 0, scrollTop: 85 };
  show(1, 'reader');
  put(1, null);
  const atTail = await next(frame => frame.key === key);
  assert(!button(atTail));
  // The native frame starts a fresh mount when it releases bottom following.
  send({ kind: 'evict', key });
  put(1, history);
  const older = await next(frame => button(frame));
  const trigger = button(older);
  assert.equal(trigger.label, '回到底部');
  assert.equal(trigger.title, trigger.label);
  assert.equal(trigger.style.width, 34);
  assert.equal(trigger.style.height, 34);
  assert.equal(trigger.style.alignItems, 'center');
  assert(nodes({ tree: trigger }).some(node => node.svg));
  event(trigger, 'key', { key: 'Enter', composing: true });
  event(trigger, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'returnToLatest'), { kind: 'returnToLatest', serial: 1 });

  show(2, 'neighbor');
  put(2, history);
  const second = await next(frame => frame.serial === 2 && button(frame));
  event(trigger, 'click', { serial: 1 });
  event(button(second), 'click', { serial: 2 });
  assert.deepEqual(await next(frame => frame.kind === 'returnToLatest'), { kind: 'returnToLatest', serial: 2 });

  send({ kind: 'evict', serial: 2, key });
  put(2, null);
  const followed = await next(frame => frame.serial === 2 && frame.key === key);
  assert(!button(followed));
  await close();
});

test('stock Chat flow renders a timed running status and retires it on settlement and session switch', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, close } = startTranscriptWorker(t);
  const key = 'chat.running-status';
  const put = (runningStatus, serial = 1) => send({ kind: 'upsert', serial, card: { key, runningStatus } });
  const status = frame => frame.key === key && frame.tree.children[0];
  const marker = (id, serial) => send({ kind: 'upsert', serial, card: { key: id, content: [{ type: 'text', text: id }] } });
  send({ kind: 'show', session: 'running', workspace: 'C:/workspace', fontSize: 16 });
  put({ running: true });
  let frame = await next(frame => status(frame));
  assert(has(frame, '深度求索中'));
  assert.equal(status(frame).style.fontSize, 14);
  assert.equal(nodes(frame).find(node => node.domRole === 'status')?.label, '深度求索中');
  const mask = nodes(frame).find(node => node.image?.source.startsWith('data:image/png;mask;base64,'));
  assert(mask);
  assert.equal(mask.style.height, 16);
  assert.equal(typeof mask.style.color, 'number');
  assert.equal(mask.style.color, 0x345ebaff);
  assert(Buffer.from(mask.image.source.split(',')[1], 'base64').includes(Buffer.from('acTL')));

  const startTime = Date.now() - 3000;
  put({ running: true, startTime, divider: true });
  frame = await next(frame => status(frame) && has(frame, '用时'));
  const first = nodes(frame).find(node => node.text?.includes('用时')).text;
  const firstId = status(frame).id;
  assert(nodes(frame).some(node => node.style?.height === 0.5));
  frame = await next(frame => status(frame) && nodes(frame).some(node => node.text?.includes('用时') && node.text !== first));
  assert.equal(status(frame).id, firstId);

  put({ running: false, holding: true, startTime, reducedMotion: true });
  frame = await next(frame => status(frame)?.style.opacity === 0);
  assert(nodes(frame).some(node => node.svg));
  assert(!nodes(frame).some(node => node.image));
  assert(!nodes(frame).some(node => node.domRole === 'status' || node.style?.opacityPulse));
  send({ kind: 'evict', key });
  marker('settled', 1);
  await next(frame => {
    assert.notEqual(frame.key, key);
    return frame.key === 'settled';
  });

  send({ kind: 'show', serial: 2, session: 'other', workspace: 'C:/workspace' });
  put({ running: true, startTime });
  marker('other-message', 2);
  await next(frame => {
    assert.notEqual(frame.key, key);
    return frame.key === 'other-message';
  });
  send({ kind: 'show', serial: 3, session: 'running', workspace: 'C:/workspace', dark: true });
  put({ running: true, startTime }, 3);
  frame = await next(frame => frame.serial === 3 && status(frame));
  assert.equal(nodes(frame).find(node => node.image).style.color, 0x7d9adfff);
  put({ running: true, startTime, reducedMotion: true }, 3);
  frame = await next(frame => frame.serial === 3 && status(frame) && nodes(frame).some(node => node.svg));
  assert(has(frame, '用时'));
  assert(nodes(frame).some(node => node.svg));
  assert(!nodes(frame).some(node => node.image || node.style?.opacityPulse));
  await close();
});

test('stock command cards render recorded results, team failures and manual compaction', { timeout: 15000 }, async t => {
  const { send, next, nodes, has, event, close } = startTranscriptWorker(t);
  const button = (frame, label) => nodes(frame).find(node => node.tag === 'button'
    && (node.label === label || flatten(node).some(child => child.text === label)));
  const put = (name, result, compactionEvents = [], serial = 1) => send({ kind: 'upsert', serial,
    card: { key: 'command:' + name, command: { name, result, seq: 12, compactionEvents } } });
  const goal = { commandId: 'goal-a', kind: 'success', text: '目标已更新\r\n \n范围说明' };
  send({ kind: 'show', session: 'owner', workspace: 'C:/workspace' });
  put('goal', goal);
  let frame = await next(frame => frame.key === 'command:goal' && button(frame, 'goal'));
  assert(!nodes(frame).some(node => node.tag === 'pre'));
  assert(has(frame, '目标已更新 范围说明'));
  assert(!has(frame, goal.text));
  event(button(frame, 'goal'), 'key', { key: 'Enter' });
  frame = await next(frame => frame.key === 'command:goal' && nodes(frame).some(node => node.tag === 'pre'));
  assert(has(frame, goal.text));
  assert(nodes(frame).some(node => node.tag === 'pre' && node.style.scroll && node.style.maxHeight === 260));

  const team = { commandId: 'team-a', kind: 'error', text: '团队不可用\n子会话禁止创建团队' };
  put('team', team);
  frame = await next(frame => frame.key === 'command:team' && button(frame, '智能体团队协作'));
  assert(has(frame, '执行失败：团队不可用'));
  assert(!has(frame, '子会话禁止创建团队'));
  event(button(frame, '智能体团队协作'), 'click');
  await next(frame => frame.key === 'command:team' && has(frame, team.text));

  const compact = { commandId: 'compact-a', kind: 'success', sourceEventSeq: 8, text: 'Compacted history' };
  const source = { kind: 'compact-checkpoint', compactionId: 'checkpoint-a', sourceCommandId: compact.commandId };
  const summary = { type: 'compaction/summary', seq: 8, time: 1000, data: { ...source,
    shadowedSeqs: [1, 2], shadowedTokenCount: 461, summary: [{ type: 'text', text: '**摘要正文**' }] } };
  const checkpoint = { type: 'user/message', seq: 9, time: 1000,
    surfaceOp: { op: 'replace', startSeq: 1, endSeq: 2 }, data: { source } };
  put('compact', compact, [summary, checkpoint]);
  frame = await next(frame => frame.key === 'command:compact' && button(frame, 'compact'));
  assert(has(frame, '461'));
  assert(!nodes(frame).some(node => node.markdown));
  event(button(frame, 'compact'), 'key', { key: 'Enter' });
  frame = await next(frame => frame.key === 'command:compact' && nodes(frame).some(node => node.markdown === '**摘要正文**'));
  const oldButton = button(frame, 'compact');
  send({ kind: 'show', serial: 2, session: 'neighbor', workspace: 'C:/workspace' });
  event(oldButton, 'key', { serial: 1, key: 'Enter' });
  put('compact', { kind: 'success', text: '没有可压缩的历史' }, [], 2);
  frame = await next(frame => frame.serial === 2 && frame.key === 'command:compact' && has(frame, '没有可压缩的历史'));
  assert(!has(frame, '461'));
  assert(!nodes(frame).some(node => node.markdown));
  await close();
});

test('stock Goal command input uses the durable arguments and decorates only the executed token', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, close } = startTranscriptWorker(t);
  const key = 'goal-command-input:41';
  const token = 'sk-fixtureTOKEN1abcdefghijklm';
  const run = { type: 'command/run', seq: 41, time: 1000, data: {
    name: 'goal', commandId: 'goal-id', args: `\t检查 /goal 与凭据 ${token}\n第二行 \t\n`, source: { kind: 'user' },
  } };
  const show = (serial, session) => send({ kind: 'show', serial, session, workspace: 'C:/workspace',
    maskCredentials: true, fontSize: 17 });
  const put = (serial, event) => send({ kind: 'upsert', serial, card: { key, goalCommandInput: event } });
  show(1, 'owner');
  put(1, run);
  const frame = await next(frame => frame.key === key);
  assert(nodes(frame).some(node => node.domRole === 'group'));
  assert(nodes(frame).some(node => node.style?.maxWidthFraction === 0.702));
  assert(nodes(frame).some(node => node.style?.backgroundColor && node.style.fontSize === 17));
  const labels = nodes(frame).filter(node => node.title === '/goal');
  assert.equal(labels.length, 1);
  assert.equal(labels[0].tag, 'span');
  assert(labels[0].style.monospace && !labels[0].events.includes('click'));
  assert(has(frame, '\t检查 /goal 与凭据 '));
  assert(has(frame, '\n第二行') && !has(frame, '第二行 \t'));
  assert(!JSON.stringify(frame.tree).includes(token));

  show(2, 'neighbor');
  put(1, run);
  send({ kind: 'upsert', serial: 2, card: { key: 'neighbor', content: [{ type: 'text', text: '另一个会话' }] } });
  await next(frame => {
    assert.notEqual(frame.key, key);
    return frame.key === 'neighbor';
  });
  show(3, 'owner');
  put(3, { ...run, data: { ...run.data, args: '' } });
  const empty = await next(frame => frame.key === key);
  assert.equal(empty.serial, 3);
  assert.equal(nodes(empty).filter(node => node.title === '/goal').length, 1);
  assert(!has(empty, '另一个会话') && !has(empty, '第二行'));
  await close();
});

test('stock workflow card follows committed members, opens the active child, and restores disclosures', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, event, close } = startTranscriptWorker(t);
  const key = 'workflow-run:2';
  const log = (seq, type, data) => ({ seq, type: `tool-workflow/${type}`, data: { runId: 'run-a', ...data } });
  const start = log(2, 'run-start', { name: 'Workflow fixture' });
  const prepare = log(3, 'agent-start', { seq: 1, phase: 'Prepare', label: 'Reader', childId: 'reader' });
  const check = log(4, 'agent-start', { seq: 2, phase: 'Check', label: 'Verifier', childId: 'verifier' });
  const finish = log(5, 'agent-end', { seq: 1, outcome: 'completed' });
  const cancel = log(6, 'agent-end', { seq: 2, outcome: 'cancelled' });
  const end = log(7, 'run-end', { stopReason: 'cancelled' });
  const put = (events, activeMembers = [], serial = 1, abandoned = false) => send({ kind: 'upsert', serial,
    card: { key, workflowRun: { events, view: { activeMembers, abandoned } } } });
  const button = (frame, label) => nodes(frame).find(node => node.tag === 'button' && node.label === label);
  send({ kind: 'show', session: 'owner', workspace: 'C:/workspace' });
  put([start]);
  await next(frame => frame.key === key && has(frame, '没有启动成员'));
  put([start, prepare, check], [{ id: 'reader', mode: 'one-shot' }]);
  let frame = await next(frame => frame.key === key && button(frame, '打开 Reader') && has(frame, 'Verifier'));
  const liveReader = button(frame, '打开 Reader');
  assert(button(frame, 'Prepare') && button(frame, 'Check'));
  assert.equal(button(frame, '打开 Verifier'), undefined);
  event(liveReader, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'workflowMember'),
    { kind: 'workflowMember', serial: 1, card: key, child: 'reader' });
  put([start, prepare, check, finish, cancel, end]);
  frame = await next(frame => frame.key === key && has(frame, '已取消') && !button(frame, '打开 Reader'));
  const completed = button(frame, 'Prepare');
  assert(completed);
  send({ kind: 'outside' });
  await next(frame => frame.key === key && has(frame, '已完成 1') && has(frame, '已取消 1') && !has(frame, 'Reader'));

  send({ kind: 'show', serial: 2, session: 'owner' });
  put([start, prepare, check, finish, cancel, end], [], 2);
  frame = await next(frame => frame.serial === 2 && has(frame, '已完成 1') && has(frame, '已取消 1'));
  assert(!has(frame, 'Reader') && has(frame, 'Verifier'));
  event(button(frame, 'Prepare'), 'click', { serial: 2 });
  frame = await next(frame => frame.serial === 2 && has(frame, 'Reader'));
  assert.equal(button(frame, '打开 Reader'), undefined);
  send({ kind: 'show', serial: 3, session: 'different' });
  event(liveReader, 'click', { serial: 1 });
  put([start, prepare, check, finish], [], 3, true);
  await next(frame => {
    assert.notEqual(frame.kind, 'workflowMember');
    return frame.serial === 3 && has(frame, '已中断 1');
  });
  await close();
});

test('stock submitted plan cards choose and preview the recorded document in their own turn', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, event, close } = startTranscriptWorker(t);
  const key = 'submitted-plans:1';
  const standard = { type: 'tool/call', seq: 2, data: { callId: 'standard', name: 'exit_plan_mode',
    arguments: JSON.stringify({ plan: '# 标准计划\n\n标准记录正文' }) } };
  const nested = { type: 'tool/ptc-dispatch-start', seq: 3, data: { subCallId: 'nested', name: 'exit_plan_mode',
    arguments: { plan: '# PTC 计划\n\nPTC 记录正文' } } };
  const oldNested = { type: 'tool/ptc-dispatch', seq: 5, data: { subCallId: 'old', name: 'exit_plan_mode',
    arguments: { plan: '# 历史计划\n\n兼容旧派发记录' } } };
  const malformed = { type: 'tool/call', seq: 6, data: { callId: 'invalid', name: 'exit_plan_mode',
    arguments: JSON.stringify({ plan: '缺少一级标题' }) } };
  const put = (events, serial = 1) => send({ kind: 'upsert', serial,
    card: { key, submittedPlans: { turn: 1, events } } });
  const button = (frame, title) => nodes(frame).find(node => node.tag === 'button' && node.label?.includes(title));
  const preview = (frame, text) => nodes(frame).find(node => node.markdown?.includes(text));

  send({ kind: 'show', session: 'owner', workspace: 'C:/workspace' });
  put([standard, nested, { ...nested, type: 'tool/ptc-dispatch', seq: 4 }, oldNested, malformed]);
  let frame = await next(frame => frame.key === key && button(frame, '历史计划'));
  assert.equal(nodes(frame).filter(node => node.tag === 'button').length, 3);
  assert(!has(frame, '缺少一级标题'));
  const first = button(frame, '标准计划');
  assert.equal(first.style.height, 60);
  assert(nodes(frame).some(node => node.svg));
  event(first, 'key', { key: 'Enter' });
  frame = await next(frame => frame.key === key && preview(frame, '标准记录正文'));
  assert(nodes(frame).some(node => node.style?.scroll && node.style.maxHeight === 280));
  assert(!preview(frame, 'PTC 记录正文'));
  event(button(frame, 'PTC 计划'), 'click');
  frame = await next(frame => frame.key === key && preview(frame, 'PTC 记录正文'));
  assert(!preview(frame, '标准记录正文'));
  event(button(frame, 'PTC 计划'), 'key', { key: 'Escape' });
  frame = await next(frame => frame.key === key && !preview(frame, 'PTC 记录正文'));
  event(button(frame, '历史计划'), 'click');
  frame = await next(frame => frame.key === key && preview(frame, '兼容旧派发记录'));
  event(button(frame, '关闭计划预览'), 'click');
  await next(frame => frame.key === key && !preview(frame, '兼容旧派发记录'));

  send({ kind: 'show', serial: 2, session: 'other', workspace: 'C:/workspace' });
  event(first, 'click', { serial: 1 });
  put([oldNested], 2);
  frame = await next(frame => frame.serial === 2 && frame.key === key && button(frame, '历史计划'));
  assert(!button(frame, '标准计划') && !preview(frame, '标准记录正文'));
  await close();
});

test('stock schedule creation card reconciles the settled task with the current catalog', { timeout: 12000 }, async t => {
  const { send, next, nodes, has, event, reply, close } = startTranscriptWorker(t);
  const task = { id: 'morning-task', title: 'Created reminder', prompt: 'Check the notes', kind: 'after',
    afterSeconds: 60, scheduledAt: '2099-01-01T00:00:00.000Z' };
  const call = (seq, callId) => ({ type: 'tool/call', seq, time: seq, data: { turn: 1, step: 1,
    callId, name: 'schedule_create', arguments: '{}' } });
  const result = (seq, callId, value) => ({ type: 'tool/result', seq, time: seq, surfaceOp: 'append', data: {
    turn: 1, step: 1, message: { source: { callId }, content: [{ type: 'text', text: JSON.stringify(value) }] },
  } });
  const key = 'schedule-created:1';
  send({ kind: 'show', session: 'owner', workspace: 'C:/workspace' });
  send({ kind: 'upsert', card: { key, scheduleCreated: { turn: 1, endSeq: 8, events: [
    call(2, 'create'), result(3, 'create', task),
    call(4, 'malformed'), result(5, 'malformed', { title: 'Wrong form' }),
    call(6, 'late'), result(10, 'late', { ...task, id: 'late-task', title: 'After the turn' }),
  ] } } });
  let initial;
  let read;
  await next(frame => {
    if (frame.key === key && has(frame, task.title)) initial = frame;
    if (frame.kind === 'scheduleCatalogRequest') read = frame;
    return initial && read;
  });
  assert(!has(initial, 'Wrong form') && !has(initial, 'After the turn'));
  assert(nodes(initial).some(node => node.style?.backgroundColor && node.style?.hoverColor));
  const openButton = frame => nodes(frame).find(node => node.tag === 'button' && node.label);
  event(openButton(initial), 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'scheduleTask'), { kind: 'scheduleTask', serial: 1, card: key, task: task.id });
  reply(read, { ok: true, value: [{ ...task, status: 'active', title: 'Renamed reminder' }] });
  await next(frame => frame.key === key && has(frame, 'Renamed reminder'));
  send({ kind: 'scheduleCatalogChanged' });
  const afterDelete = await next(frame => frame.kind === 'scheduleCatalogRequest');
  reply(afterDelete, { ok: true, value: [] });
  const deleted = await next(frame => frame.key === key && has(frame, '已删除'));
  assert.equal(openButton(deleted), undefined);
  send({ kind: 'show', serial: 2, session: 'different', workspace: 'C:/workspace' });
  event(openButton(initial), 'click', { serial: 1 });
  send({ kind: 'upsert', serial: 2, card: { key: 'assistant:2', assistant: { text: 'Different session' } } });
  await next(frame => {
    assert.notEqual(frame.kind, 'scheduleTask');
    return frame.key === 'assistant:2' && nodes(frame).some(node => node.markdown?.includes('Different session'));
  });
  await close();
});

test('stock trajectory projects committed records, opens details and isolates session changes', { timeout: 12000 }, async t => {
  const { close, event, has, next, nodes, send } = startTranscriptWorker(t, 'trajectory');
  const entry = (seq, type, data, surfaceOp) => ({ seq, type, data, surfaceOp, time: 5000 + seq * 300 });
  const text = value => [{ type: 'text', text: value }];
  const events = [
    entry(1, 'turn/start', { turn: 1 }), entry(2, 'step/start', { turn: 1, step: 1 }),
    entry(3, 'user/message', { id: 'user', role: 'user', source: { kind: 'user' }, content: text('Trajectory question') }, 'append'),
    entry(4, 'assistant/message', { turn: 1, step: 1, stream: [], message: {
      id: 'reply', role: 'assistant', source: { kind: 'model', model: 'test', provider: 'fixture' },
      content: text('Trajectory response'),
    } }, 'append'),
    entry(5, 'step/end', { turn: 1, step: 1 }), entry(6, 'turn/end', { turn: 1, reason: { kind: 'completed' } }),
  ];
  send({ kind: 'show', session: 'trajectory-a', dark: true });
  send({ kind: 'history', events, hasMore: false });
  const open = await next(frame => has(frame, 'Trajectory response') && !has(frame, '正在加载轨迹'));
  assert(has(open, 'Trajectory question'));
  assert(nodes(open).some(n => n.nativeSlot === 'trajectory-scroll' && n.measure && n.style.scroll));
  const row = nodes(open).find(n => n.tag === 'tr' && n.label?.includes('助手'));
  event(row, 'click');
  const detail = await next(frame => has(frame, '请求计时'));
  assert(nodes(detail).some(n => n.label === '关闭详情'));
  event(nodes(detail).find(n => n.label === '关闭详情'), 'click');
  const closed = await next(frame => has(frame, 'Trajectory response') && !has(frame, '请求计时'));
  const track = nodes(closed).find(n => n.label?.startsWith('时间线概览') && n.measure);
  const span = nodes(closed).filter(n => n.pointerTarget).at(-1);
  assert(track && span);
  event(track, 'geometry', { x: 0, y: 0, top: 0, left: 0, height: 50, width: 500, viewport: 500, viewportHeight: 50 });
  const point = { clientX: 490, clientY: 23 };
  event(span, 'pointerDown', { detail: point });
  event(track, 'pointerUp', { detail: point });
  const focused = await next(frame => has(frame, '请求计时'));
  const search = nodes(focused).find(n => n.label === '搜索轨迹' && n.input);
  event(search, 'change', { value: 'response' });
  await next(frame => nodes(frame).some(n => n.input?.value === 'response'));
  send({ kind: 'show', serial: 2, session: 'trajectory-b' });
  send({ kind: 'history', events, hasMore: false });
  send({ kind: 'history', serial: 2, events: [], hasMore: false });
  const other = await next(frame => frame.kind === 'frame' && frame.serial === 2);
  assert(!has(other, 'Trajectory response'));
  assert(!nodes(other).some(n => n.input?.value === 'response'));

  send({ kind: 'show', serial: 3, session: 'trajectory-c' });
  send({ kind: 'history', serial: 3, events, hasMore: true });
  const paged = await next(frame => frame.serial === 3 && nodes(frame).some(n => n.label === '加载更早的历史'));
  const pane = nodes(paged).find(n => n.nativeSlot === 'trajectory-scroll');
  const bounds = { serial: 3, x: 0, y: 0, top: 0, left: 0, height: 800, width: 500, viewport: 500, viewportHeight: 400 };
  event(pane, 'geometry', bounds);
  event(pane, 'geometry', { ...bounds, height: 900 });
  // The search update is a barrier for both geometry messages. Neither a
  // first layout nor a resize should be interpreted as scrolling to the top.
  event(nodes(paged).find(n => n.label === '搜索轨迹' && n.input), 'change', { serial: 3, value: 'prompt' });
  const changed = await next(frame => frame.serial === 3 &&
    (frame.kind === 'loadOlder' || nodes(frame).some(n => n.input?.value === 'prompt')));
  assert.notEqual(changed.kind, 'loadOlder');
  event(nodes(changed).find(n => n.label === '加载更早的历史'), 'click', { serial: 3 });
  await next(frame => frame.kind === 'loadOlder' && frame.serial === 3);
  send({ kind: 'history', serial: 3, change: 'prepend', hasMore: false, events: [
    entry(0, 'user/message', { id: 'earlier', role: 'user', source: { kind: 'user' }, content: text('Earlier prompt') }, 'append'),
  ] });
  await next(frame => frame.serial === 3 && has(frame, 'Earlier prompt'));
  await close();
});

test('stock statistics and reply usage retain anchored disclosure across live updates', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const show = (serial, performanceUsage) =>
    send({ kind: 'show', serial, session: 'session-' + serial, workspace: 'C:/fixture', performanceUsage });
  const stats = (serial, steps) => send({ kind: 'upsert', serial, card: { key: 'statistics', statistics: {
    sessionStats: { turns: steps, steps, llmMs: 1200, toolMs: 40, ttftMs: 120,
      ttftSteps: 2, decodeMs: 800, decodeTokens: 40 },
    tokenUsage: { uncachedInputTokens: 2400, cacheReadTokens: 600, cacheWriteTokens: 200, outputTokens: 50 },
  } } });
  const portal = frame => nodes(frame).find(node => node.portal);
  const buttons = frame => nodes(frame).filter(node => node.tag === 'button');
  show(1, 'detailed');
  stats(1, 2);
  const first = await next(frame => frame.key === 'statistics');
  assert.equal(buttons(first).length, 2);
  assert.equal(nodes(first).filter(node => node.svg).length, 2);
  event(buttons(first)[0], 'key', { key: 'Enter' });
  const activity = await next(frame => portal(frame));
  assert.equal(portal(activity).style.width, 300);
  assert(nodes(activity).some(node => node.style.anchorName === portal(activity).style.positionAnchor));
  assert(nodes(activity).some(node => node.style?.gridColumns === 2));
  stats(1, 3);
  const updated = await next(frame => frame.key === 'statistics');
  assert(portal(updated) && has(updated, '3'));
  event(portal(updated), 'key', { key: 'Escape' });
  const closed = await next(frame => frame.key === 'statistics' && !portal(frame));
  event(buttons(closed)[1], 'click');
  const usage = await next(frame => frame.key === 'statistics' && portal(frame));
  assert(has(usage, '3,250'));
  send({ kind: 'outside' });
  await next(frame => frame.key === 'statistics' && !portal(frame));

  const sample = { inputTokens: 800, cacheReadTokens: 200, cacheWriteTokens: 0,
    outputTokens: 50, reasoningTokens: 12, totalTokens: 1050 };
  const attempt = (type, step, data) => ({ type, data: { turn: 1, step, ...data } });
  const usageEvents = [
    attempt('turn/start'),
    attempt('step/start', 1),
    attempt('assistant/message', 1, { usage: sample, message: { source: { provider: 'fixture', model: 'usage' } } }),
    attempt('step/end', 1),
    attempt('turn/end', undefined, { reason: { kind: 'completed' } }),
  ];
  const reply = (serial, usageEvents) => send({ kind: 'upsert', serial, card: { key: 'reply:1',
    reply: { text: 'fixture', canFork: true, forkAt: 4, usageEvents } } });
  reply(1, usageEvents);
  const footer = await next(frame => frame.key === 'reply:1');
  const usageButton = buttons(footer).find(node => nodes({ tree: node }).some(child => child.text?.includes('1.1')));
  assert(usageButton, JSON.stringify(nodes(footer).map(node => node.text).filter(Boolean)));
  event(usageButton, 'click');
  const turn = await next(frame => portal(frame));
  assert(has(turn, 'fixture/usage') && has(turn, '1,050') && has(turn, '12'));

  show(2, 'compact');
  stats(2, 1);
  const compact = await next(frame => frame.key === 'statistics');
  assert.equal(compact.serial, 2);
  assert.equal(buttons(compact).length, 0);
  reply(2, usageEvents);
  assert(!has(await next(frame => frame.key === 'reply:1'), '1.1'));
  show(3, 'detailed');
  reply(3, usageEvents.filter(event => event.type !== 'step/end'));
  assert(!has(await next(frame => frame.key === 'reply:1'), '1.1'));
  await close();
});

test('stock changed-files card folds, previews and opens the selected review coordinate', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'workspace-review:71';
  const files = Array.from({ length: 5 }, (_, index) => ({ path: `docs/file-${index}.txt`,
    display: `docs/file-${index}.txt`, added: 2, deleted: 1 }));
  const result = (request, body) => send({ kind: 'reply', serial: request.serial,
    request: request.request, result: { status: 200, body } });
  const button = (frame, label) => nodes(frame).find(node => node.tag === 'button' && node.label?.includes(label));
  const card = serial => next(frame => frame.key === key && frame.serial === serial && button(frame, 'file-0.txt'));
  const upsert = serial => send({ kind: 'upsert', serial, card: { key, changes: { seq: 71, turn: 4 } } });
  const summary = { turn: 4, files, total: files.length, added: 10, deleted: 5 };

  send({ kind: 'show', session: 'owner', workspace: 'C:/fixture' });
  upsert(1);
  const read = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'changesSummary');
  assert.equal(read.card, key);
  assert.equal(read.seq, 71);
  const info = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'host');
  result(info, { name: 'Windows', available: true, fileManager: 'explorer' });
  result(read, summary);
  const folded = await card(1);
  assert(!button(folded, 'file-4.txt'));
  event(button(folded, '展开全部'), 'key', { key: 'Enter' });
  const expanded = await next(frame => frame.key === key && button(frame, 'file-4.txt'));
  const anchor = nodes(expanded).find(node => node.pointerEvents?.includes('pointerEnter')
    && button({ tree: node }, 'file-4.txt'));
  assert(anchor);
  event(anchor, 'pointerEnter');
  const diff = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'changesDiff');
  assert.equal(diff.card, key);
  assert.equal(diff.seq, 71);
  assert.equal(diff.index, 4);
  result(diff, { kind: 'text', path: files[4].path, display: files[4].display, before: true, after: true, coarse: false,
    hunks: [{ oldStart: 1, oldLines: 1, newStart: 1, newLines: 1, lines: ['-old fixture', '+new fixture'] }] });
  const preview = await next(frame => frame.key === key && has(frame, 'new fixture'));
  assert(nodes(preview).some(node => node.portal && node.style.positionAnchor?.startsWith('hover-card:')));
  event(button(preview, 'file-4.txt'), 'click');
  const open = await next(frame => frame.kind === 'openChangesReview');
  assert.deepEqual(open, { kind: 'openChangesReview', serial: 1, card: key, seq: 71, turn: 4, index: 4 });
  send({ ...open, kind: 'showReview', ticket: 3 });
  const pane = frame => frame.key === 'changes-review:3';
  const apps = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'applications');
  assert.deepEqual(apps, { kind: 'presentedFile', serial: 1, request: apps.request, operation: 'applications',
    card: key, seq: 71, index: 4, review: 3 });
  result(apps, [{ id: 'editor', name: 'Review Editor', default: true }]);
  const ready = await next(frame => pane(frame) && button(frame, '显示文件位置'));
  event(button(ready, '显示文件位置'), 'click');
  const launch = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'launch');
  assert.equal(launch.review, 3);
  assert.equal(launch.action, 'reveal');
  assert.equal(launch.seq, 71);
  assert.equal(launch.index, 4);
  send({ kind: 'reply', request: launch.request, result: { status: 204, body: null } });
  const review = await next(frame => pane(frame) && has(frame, 'new fixture') && button(frame, '显示文件位置')?.disabled === false);
  event(button(review, '左右对比'), 'click');
  const unified = await next(frame => pane(frame) && has(frame, 'new fixture'));
  event(button(unified, '自动换行'), 'click');
  const wrapped = await next(frame => pane(frame) && has(frame, 'new fixture'));
  event(button(wrapped, '在侧边栏打开'), 'click');
  const request = await next(frame => frame.kind === 'reviewResource');
  assert.equal(request.seq, 71);
  assert.equal(request.index, 4);
  assert.equal(request.ticket, 3);
  event(button(wrapped, '选择要查看的文件'), 'click');
  const choices = await next(frame => pane(frame) && has(frame, 'file-1.txt'));
  const pick = nodes(choices).find(n => n.tag === 'button' && has({ tree: n }, 'file-1.txt'));
  event(pick, 'click');
  const selected = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'changesDiff');
  assert.equal(selected.index, 1);
  result(selected, { kind: 'text', path: files[1].path, display: files[1].display, before: false, after: true, coarse: false,
    hunks: [{ oldStart: 0, oldLines: 0, newStart: 1, newLines: 201, lines: Array.from({length:201}, (_,i) => '+fixture line ' + i) }] });
  const first = await next(frame => pane(frame) && has(frame, 'fixture line 0'));
  assert(!has(first, 'fixture line 160'));
  event(button(first, '下一页'), 'click');
  const second = await next(frame => pane(frame) && has(frame, 'fixture line 80'));
  assert(!has(second, 'fixture line 0'));
  send({ kind: 'closeReview', serial: 1 });

  send({ kind: 'show', serial: 2, session: 'neighbor', workspace: 'C:/neighbor' });
  event(button(preview, 'file-4.txt'), 'click');
  upsert(2);
  const reread = await next(frame => frame.kind === 'openChangesReview'
    || frame.kind === 'presentedFile' && frame.operation === 'changesSummary');
  assert.equal(reread.serial, 2);
  assert.equal(reread.operation, 'changesSummary');
  result(reread, summary);
  assert(!button(await card(2), 'file-4.txt'));

  send({ kind: 'upsert', serial: 2, card: { key: 'workspace-review:72', changes: { seq: 72, turn: 5 } } });
  const singleRead = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'changesSummary' && frame.seq === 72);
  const onlyFile = { path: 'docs/only-file.txt', display: 'only-file.txt', added: 0, deleted: 0, binary: true };
  result(singleRead, { turn: 5, files: [onlyFile], total: 1, added: 0, deleted: 0 });
  const single = await next(frame => frame.key === 'workspace-review:72' && button(frame, 'only-file.txt'));
  assert(has(single, '二进制') && !button(single, '展开全部'));
  event(button(single, 'only-file.txt'), 'click', { serial: 2 });
  const singleOpen = await next(frame => frame.kind === 'openChangesReview');
  assert.equal(singleOpen.serial, 2);
  assert.equal(singleOpen.seq, 72);
  assert.equal(singleOpen.index, 0);
  await close();
});

test('stock job notices show the original trigger only when the inbox claim qualifies', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const body = 'background job job-notice-fixture completed';
  const upsert = (key, evidence, serial = 1) => send({ kind: 'upsert', serial, card: { key, jobNotice: {
    event: { type: 'user/message', seq: 12, time: 1765252200000, data: { id: 'notice-1',
      source: { kind: 'tool-jobs', summary: 'fixture closed' }, content: [{ type: 'text', text: body },
        { type: 'fixture-extension', evidence: 'unknown block survived' }] } }, evidence,
  } } });
  const card = (key, serial = 1) => next(frame => frame.key === key && frame.serial === serial);
  const triggerTitle = '后台任务状态更新';
  const explanation = '这条通知触发了本轮回复';
  const step = { turnStart: 6, step: 1, nextStep: { seq: 7, contains: true, firstHuman: null } };
  const button = frame => nodes(frame).find(node => node.tag === 'button');

  send({ kind: 'show', session: 'owner' });
  upsert('wake', { turnStart: 6, step: 1, nextTurn: { seq: 8, contains: true } });
  const wake = await card('wake');
  assert(has(wake, triggerTitle) && !has(wake, body));
  event(button(wake), 'key', { key: 'Enter' });
  const expanded = await next(frame => frame.key === 'wake' && has(frame, body));
  assert(has(expanded, explanation));

  upsert('idle-step', step);
  assert(has(await card('idle-step'), triggerTitle));
  upsert('ongoing-step', { ...step, step: 2 });
  assert(!has(await card('ongoing-step'), triggerTitle));
  upsert('human-claim', { ...step, nextStep: { ...step.nextStep, firstHuman: 'other-operator' } });
  const humanClaim = await card('human-claim');
  assert(!has(humanClaim, triggerTitle));
  event(button(humanClaim), 'click');
  const details = await next(frame => frame.key === 'human-claim' && has(frame, body));
  assert(!has(details, explanation));
  assert(has(details, 'unknown block survived'));

  send({ kind: 'show', serial: 2, session: 'neighbor' });
  upsert('wake', null, 2);
  const neighbor = await card('wake', 2);
  assert(!has(neighbor, triggerTitle) && !has(neighbor, body));
  await close();
});

test('stock model status cards count down, preserve disclosure and isolate sessions', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'retry:1:1:r1';
  const retry = (state, attempt, serial = 1) => send({ kind: 'upsert', serial, card: { key, modelStatus: {
    kind: 'model-retry', data: { current: { seq: attempt + 10, retry: attempt, mode: 'normal', maxRetries: 3,
      delayMs: 3250, retryState: state, failure: { code: 'SERVER', message: 'HTTP 503 synthetic response' } } },
  } } });
  const retryFrame = (label, serial = 1) => next(frame => frame.key === key && frame.serial === serial &&
    (has(frame, label) || nodes(frame).some(node => node.label === label)));

  send({ kind: 'show', session: 'owner' });
  retry('scheduled', 1);
  const started = await retryFrame('正在重试模型请求（1/3） · 4s');
  assert(!has(started, 'HTTP 503'));
  event(nodes(started).find(node => node.tag === 'button'), 'key', { key: 'Enter' });
  const expanded = await retryFrame('HTTP 503');
  assert(has(expanded, '3250毫秒'));
  const tick = await retryFrame('正在重试模型请求（1/3） · 3s');
  assert(has(tick, 'HTTP 503'));
  retry('started', 1);
  assert(has(await retryFrame('已重试模型请求（1/3）'), 'HTTP 503'));
  retry('scheduled', 2);
  assert(has(await retryFrame('正在重试模型请求（2/3）'), 'HTTP 503'));
  retry('cancelled', 2);
  assert(has(await retryFrame('模型请求重试已取消（2/3）'), 'HTTP 503'));

  const failure = (id, code, message, serial = 1) => send({ kind: 'upsert', serial,
    card: { key: id, modelStatus: { kind: 'turn-error', data: { code, message } } } });
  failure('failure:1', 'INVALID_REQUEST', 'HTTP 400 synthetic response');
  const failed = await next(frame => frame.key === 'failure:1');
  assert(has(failed, '本轮运行失败') && has(failed, 'HTTP 400') && has(failed, 'INVALID_REQUEST'));
  failure('failure:2', 'INTERRUPTED', 'Previous process terminated');
  const interrupted = await next(frame => frame.key === 'failure:2');
  assert(has(interrupted, '任务已停止') && !has(interrupted, 'INTERRUPTED'));

  send({ kind: 'show', serial: 2, session: 'neighbor' });
  retry('cancelled', 2, 2);
  const neighbor = await retryFrame('模型请求重试已取消（2/3）', 2);
  assert(!has(neighbor, 'HTTP 503'));
  await close();
});

test('stock turn process controls emit scoped disclosure and retain the stopped state', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'process:3';
  const upsert = (open, reason = 'completed') => send({ kind: 'upsert', card: {
    key, turn: 3, process: { open, foldable: reason === 'completed', startTime: 1000,
      end: { time: 4500, reason }, messageCount: 1, toolCallCount: 2, subagentCount: 0 },
  } });
  const button = frame => nodes(frame).find(node => node.tag === 'button');
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture' });
  upsert(false);
  const closed = await next(frame => frame.key === key);
  assert(button(closed) && !button(closed).disabled && has(closed, '已完成'));
  assert(!nodes(closed).some(node => node.style?.rotateIcon));
  event(button(closed), 'key', { key: 'Enter' });
  const disclosure = open => ({ kind: 'processDisclosure', serial: 1, card: key, turn: 3, open });
  assert.deepEqual(await next(frame => frame.kind === 'processDisclosure'), disclosure(true));
  upsert(true);
  const opened = await next(frame => frame.key === key);
  assert(nodes(opened).some(node => node.style?.rotateIcon));
  event(button(opened), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'processDisclosure'), disclosure(false));
  upsert(true, 'aborted');
  const stopped = await next(frame => frame.key === key);
  assert(button(stopped).disabled && has(stopped, '已停止'));
  await close();
});

test('stock step process groups show live activity, preserve member order and use profile presentation', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'step-process:a';
  const reason = { key: 'reasoning:a', slot: '3/reasoning:a', reasoning: '核对当前资料', running: true };
  const tool = { key: 'tool:b', slot: '4/tool:b', block: { callId: 'b', name: 'read', time: 18,
    phase: 'start', argsRaw: '{"file_path":"fixture.md"}', subCalls: [] } };
  const read = { ...tool, block: { ...tool.block, kind: 'tool-result', call: { name: 'read' } } };
  const cancelled = { ...tool, block: { ...tool.block, name: 'write', kind: 'tool-result', call: null } };
  const buttons = frame => nodes(frame).filter(node => node.tag === 'button');
  const members = frame => nodes(frame).flatMap(node => node.nativeSlot ?? []);
  const show = (serial, transcriptView) => send({ kind: 'show', serial, session: 's' + serial,
    workspace: 'C:/fixture', chatPreferences: { transcriptView } });
  const upsert = (serial, items, ended = null) => send({ kind: 'upsert', serial, card: {
    key, processGroup: { turn: 4, members: items, ended },
  } });
  show(1, 'standard');
  upsert(1, [reason]);
  const thinking = await next(frame => frame.key === key && has(frame, '核对当前资料'));
  assert.equal(buttons(thinking).length, 1);
  assert(!members(thinking).length);
  upsert(1, [reason, tool]);
  const reading = await next(frame => frame.key === key && has(frame, 'fixture.md'));
  event(buttons(reading)[0], 'key', { key: 'Enter' });
  const expanded = await next(frame => frame.key === key && members(frame).length === 2);
  assert.deepEqual(members(expanded), [reason.slot, tool.slot]);
  assert(nodes(expanded).some(node => node.style?.scroll && node.style.maxHeight === 400));
  upsert(1, [reason, read], 'completed');
  const settled = await next(frame => frame.key === key && !has(frame, 'fixture.md'));
  assert.deepEqual(members(settled), [reason.slot, tool.slot]);
  event(buttons(settled)[0], 'click');
  await next(frame => frame.key === key && !members(frame).length);
  show(2, 'detailed');
  upsert(2, [reason, tool]);
  const liveDetail = await next(frame => frame.key === key && frame.serial === 2);
  assert.equal(buttons(liveDetail).length, 0);
  assert.deepEqual(members(liveDetail), [reason.slot, tool.slot]);
  upsert(2, [reason, read], 'completed');
  const history = await next(frame => frame.key === key && frame.serial === 2 && buttons(frame).length);
  assert.equal(members(history).length, 0);
  show(3, 'verbose');
  upsert(3, [reason, read], 'completed');
  const verbose = await next(frame => frame.key === key && frame.serial === 3);
  assert.equal(buttons(verbose).length, 0);
  assert.deepEqual(members(verbose), [reason.slot, tool.slot]);
  show(4, 'standard');
  upsert(4, [{ ...cancelled, block: { ...cancelled.block, call: { name: 'write' } } }], 'completed');
  await next(frame => frame.key === key && frame.serial === 4 && has(frame, '已写入文件'));
  upsert(4, [cancelled], 'aborted');
  await next(frame => frame.key === key && frame.serial === 4 && !has(frame, '已写入文件'));
  await close();
});

test('stock turn navigation previews and selects a virtualized committed turn', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const items = Array.from({ length: 60 }, (_, index) => ({
    turn: index + 1, seq: index * 8, prompt: 'Question ' + (index + 1), response: 'Reply ' + (index + 1),
  }));
  const key = 'navigation';
  const buttons = frame => nodes(frame).filter(node => node.tag === 'button');
  const mark = (frame, turn) => buttons(frame).find(button => button.label?.endsWith(` ${turn} 轮`));
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture' });
  send({ kind: 'upsert', card: { key, navigation: { items, active: 1, busy: null, height: 120, previewWidth: 280 } } });
  const rail = await next(frame => frame.key === key);
  assert(buttons(rail).length < 25);
  const first = mark(rail, 1);
  assert(first, JSON.stringify(buttons(rail).map(button => button.label)));
  event(first, 'pointerMove');
  const preview = await next(frame => frame.key === key && has(frame, 'Question 1'));
  assert(has(preview, 'Reply 1'));
  const nav = nodes(preview).find(node => node.tag === 'nav');
  event(nav, 'pointerLeave');
  await next(frame => frame.key === key && !has(frame, 'Question 1'));
  send({ kind: 'navigationScroll', delta: 270 });
  const scrolled = await next(frame => frame.key === key && !mark(frame, 1) && mark(frame, 31));
  event(mark(scrolled, 31), 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'navigateTurn'),
    { kind: 'navigateTurn', serial: 1, turn: 31, seq: 240 });
  send({ kind: 'upsert', card: { key, navigation: { items, active: 31, busy: 31, height: 120, previewWidth: 280 } } });
  const busy = await next(frame => frame.key === key && nodes(frame).some(node => node.style?.opacityPulse));
  assert.deepEqual(nodes({ tree: mark(busy, 31) }).find(node => node.style?.opacityPulse)?.style.opacityPulse,
    { start: 1, middle: .35, seconds: 1 });
  await close();
});

test('stock message skill references open the catalog file only in the owning session', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'skill-message';
  const show = (serial, session, skillUi = true) => send({ kind: 'show', serial, session, workspace: 'C:/fixture', skillUi });
  const put = (serial, skillNames) => send({ kind: 'upsert', serial, card: { key, skillNames,
    content: [{ type: 'text', text: '/guide and /not-a-skill' }] } });
  const chip = frame => nodes(frame).find(node => node.role === 'button' && node.label === '/guide');
  const reply = (serial, request, path) => send({ kind: 'reply', serial, request, result: { ok: true,
    value: { skills: [{ name: 'guide', path }] } } });

  show(1, 'owner');
  put(1, []);
  let frame = await next(frame => frame.serial === 1 && frame.key === key);
  assert(!chip(frame));
  put(1, ['guide']);
  frame = await next(frame => frame.serial === 1 && frame.key === key && chip(frame));
  assert(flatten(chip(frame)).some(node => node.svg));
  assert(!nodes(frame).some(node => node.label === '/not-a-skill'));
  const old = chip(frame);
  event(old, 'click');
  const first = await next(frame => frame.kind === 'skillCatalogRequest' && frame.serial === 1);

  show(2, 'neighbor');
  put(2, ['guide']);
  reply(1, first.request, 'C:/fixture/old/SKILL.md');
  event(old, 'click', { serial: 1 });
  frame = await next(frame => {
    assert.notEqual(frame.kind, 'skillResource');
    return frame.serial === 2 && frame.key === key && chip(frame);
  });
  event(chip(frame), 'click', { serial: 2 });
  const current = await next(frame => frame.kind === 'skillCatalogRequest' && frame.serial === 2);
  reply(2, current.request, 'C:/fixture/Current skill/SKILL.md');
  assert.deepEqual(await next(frame => frame.kind === 'skillResource'), { kind: 'skillResource', serial: 2,
    address: 'dsh-resource://file/session/neighbor/C:/fixture/Current%20skill/SKILL.md' });

  send({ kind: 'skillCatalogChanged', serial: 2 });
  event(chip(frame), 'click', { serial: 2 });
  const refreshed = await next(frame => frame.kind === 'skillCatalogRequest' && frame.serial === 2);
  reply(2, refreshed.request, undefined);
  put(2, []);
  await next(frame => {
    assert.notEqual(frame.kind, 'skillResource');
    return frame.serial === 2 && frame.key === key && has(frame, '/guide and /not-a-skill');
  });

  show(3, 'neighbor', false);
  put(3, ['guide']);
  frame = await next(frame => frame.serial === 3 && frame.key === key);
  assert(!chip(frame));
  assert(has(frame, '/guide and /not-a-skill'));
  await close();
});

test('stock skill tool rows show the recorded lifecycle and scope their details', { timeout: 15000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const call = { callId: 'skill-1', name: 'skill', argsRaw: '{"name":"project-guide"}', subCalls: [] };
  const output = '第一行说明\n第二行说明';
  const result = { ...call, kind: 'tool-result', call: { name: 'skill', argsRaw: call.argsRaw },
    content: [{ type: 'text', text: output }], isError: false };
  const put = (block, serial = 1) => send({ serial, kind: 'upsert', card: { key: block.callId, block } });
  // The collapsed program also takes its label from the nested skill.
  const disclosure = frame => nodes(frame).findLast(node => node.role === 'button' && node.events.includes('click')
    && flatten(node).some(child => child.text === '加载技能'));
  const body = frame => nodes(frame).find(node => node.tag === 'pre' && flatten(node).some(child => child.text === output));
  send({ kind: 'show', session: 'owner', workspace: 'C:/fixture', fontSize: 16 });
  put({ ...call, phase: 'preparing' });
  let frame = await next(frame => frame.key === call.callId && nodes(frame).some(n => n.label === '准备加载技能'));
  assert(!has(frame, '准备加载技能'), 'screen-reader label must not create a second text run');
  assert(nodes(frame).some(node => node.svg && node.style.width === 14));
  assert.equal(disclosure(frame), undefined);
  put({ ...call, phase: 'start' });
  await next(frame => frame.key === call.callId && has(frame, 'project-guide'));

  put(result);
  frame = await next(frame => frame.key === call.callId && disclosure(frame));
  assert(!body(frame));
  const row = disclosure(frame);
  const group = row.style.hoverGroup;
  assert.equal(row.style.height, 26);
  const hover = flatten(row).map(node => node.style).filter(style => style?.groupOpacity?.group === group);
  assert.deepEqual(hover.map(style => [style.opacity, style.groupOpacity.value]), [[1, 0], [0, 1]]);
  assert(row.children.some(node => node.style?.flexDirection === 'row'
    && flatten(node).some(child => child.text === 'project-guide')));
  event(row, 'key', { key: 'Enter' });
  frame = await next(frame => frame.key === call.callId && body(frame));
  assert.equal(body(frame).style.scroll, true);
  assert(nodes(frame).some(node => node.tag === 'section' && node.style.maxHeight === 260));
  const inspect = nodes(frame).find(node => node.tag === 'button' && flatten(node).some(child => child.text === '查看'));
  assert(inspect);
  assert.equal(inspect.style.focusOpacity, 1);
  event(inspect, 'click');
  frame = await next(frame => frame.key === call.callId && has(frame, call.argsRaw));
  assert(body(frame));
  const stale = disclosure(frame);

  const failure = { ...result, isError: true, content: [{ type: 'text', text: '无法加载技能\n错误明细' }] };
  send({ kind: 'show', serial: 2, session: 'neighbor', workspace: 'C:/fixture' });
  const nested = { ...failure, parentCallId: 'ptc' };
  put({ callId: 'ptc', name: 'run_code', argsRaw: '{}', phase: 'start', subCalls: [nested] }, 2);
  await expandProgram(next, event, 'ptc', 2);
  frame = await next(frame => frame.serial === 2 && frame.key === 'ptc' && has(frame, '无法加载技能'));
  event(stale, 'click', { serial: 1 });
  assert(!has(frame, '错误明细'));
  event(disclosure(frame), 'click', { serial: 2 });
  frame = await next(frame => frame.serial === 2 && frame.key === 'ptc' && has(frame, '无法加载技能\n错误明细'));
  assert(!body(frame));
  const interrupted = { ...nested, error: { code: 'interrupted' }, content: [] };
  put({ callId: 'ptc', name: 'run_code', argsRaw: '{}', phase: 'start', subCalls: [interrupted] }, 2);
  await next(frame => frame.serial === 2 && frame.key === 'ptc' && has(frame, 'skill 加载已中止'));
  await close();
});

test('stock Cordis cards render source tabs and follow the selected session inventory', { timeout: 20000 }, async t => {
  const { event, has, next, nodes, send, reply, close } = startTranscriptWorker(t);
  const hostCode = '// Host fixture\r\n// Second line';
  const clientCode = '// Client fixture';
  const pluginId = 'fixture-plugin';
  const packageId = 'fixture-package';
  const call = (name, callId, args) => ({ name, callId, argsRaw: JSON.stringify(args), subCalls: [] });
  const settled = (block, seq, text, meta, extra = {}) => ({ ...block, seq, kind: 'tool-result',
    call: { name: block.name, argsRaw: block.argsRaw }, content: [{ type: 'text', text }], isError: false, meta, ...extra });
  const show = (serial, session) => send({ kind: 'show', serial, session, workspace: 'C:/fixture' });
  const put = (block, serial = 1) => send({ kind: 'upsert', serial, card: { key: block.callId, block } });
  const frameFor = (key, text) => next(frame => frame.key === key && has(frame, text));
  const inventory = (serial = 1) => next(frame => frame.kind === 'cordisInventoryRequest' && frame.serial === serial);
  const button = (frame, text) => nodes(frame).find(node => node.tag === 'button'
    && (node.label === text || flatten(node).some(child => child.text === text)));
  const read = (request, fields = {}) => reply(request, { ok: true, value: [{
    agentId: 'owner', pluginId, packages: [{ packageId, name: 'fixture', hasHostHalf: true, hasClientHalf: false }],
    ...fields,
  }] });

  show(1, 'owner');
  put({ ...call('read', 'regular', { file_path: 'note.txt' }), phase: 'start' });
  await next(frame => {
    assert.notEqual(frame.kind, 'cordisInventoryRequest');
    return frame.key === 'regular';
  });
  const define = call('cordis_define', 'define', { name: 'Cordis fixture', purpose: 'Verify card projection',
    code: { host: hostCode, client: clientCode } });
  put({ ...define, phase: 'preparing' });
  const initial = await inventory();
  await frameFor('define', '注册 Cordis 插件');
  put(settled(define, 18, '已注册', { pluginId, packageId }));
  read(initial);
  let frame = await frameFor('define', '待激活');
  event(button(frame, '注册 Cordis 插件'), 'key', { key: 'Enter' });
  frame = await frameFor('define', clientCode);
  assert(button(frame, 'Client').selected && !button(frame, 'Host').selected);
  event(button(frame, 'Host'), 'key', { key: 'Enter' });
  frame = await frameFor('define', 'Second line');
  assert(button(frame, 'Host').selected && !has(frame, clientCode));
  event(button(frame, '复制'), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'copy'), { kind: 'copy', serial: 1, text: hostCode });

  const run = (id, seq, mode = 'run') => settled(call('cordis_run', id, { pluginId, packageId, mode }),
    seq, `${id} output`, { pluginId, packageId, pluginRunId: id });
  put(run('first', 21));
  read(await inventory(), { activeRun: { packageId, pluginRunId: 'first' } });
  frame = await frameFor('first', '运行中');
  assert(has(frame, 'first output'));
  event(button(frame, '查看'), 'key', { key: 'Enter' });
  await frameFor('first', '"mode":"run"');

  put(run('latest', 35, 'update'));
  read(await inventory(), {
    activeRun: { packageId, pluginRunId: 'latest' }, packages: [{ packageId, hasClientHalf: true }],
  });
  let latest, superseded;
  await next(frame => {
    if (frame.key === 'first' && has(frame, '已有更新')) superseded = frame;
    if (frame.key === 'latest' && has(frame, 'Client 待激活')) latest = frame;
    return superseded && latest;
  });
  assert(has(latest, '更新 Cordis 插件') && has(latest, 'latest output'));

  put(settled(call('cordis_stop', 'stop', { pluginId }), 41, '已停止'));
  const stopping = await inventory();
  await frameFor('stop', '停止 Cordis 插件');
  read(stopping);
  await frameFor('latest', '待激活');
  const remove = settled(call('cordis_undefine', 'remove', { pluginId }), 46, '已移除');
  put({ ...call('run_code', 'program', {}), phase: 'start', subCalls: [{ ...remove, parentCallId: 'program' }] });
  const removing = await inventory();
  await expandProgram(next, event, 'program', 1);
  await frameFor('program', '移除 Cordis 插件');
  reply(removing, { ok: true, value: [] });
  frame = await frameFor('latest', '包已不存在');
  assert(!has(frame, 'latest output'));

  put(run('late', 51));
  const stale = await inventory();
  show(2, 'neighbor');
  put(run('first', 21), 2);
  const neighborRequest = await inventory(2);
  read(stale, { activeRun: { packageId, pluginRunId: 'first' } });
  reply(neighborRequest, { ok: true, value: [] });
  frame = await next(frame => frame.serial === 2 && frame.key === 'first' && has(frame, '待激活'));
  assert(!has(frame, '已有更新') && !has(frame, '包已不存在'));
  await close();
});

test('stock Cordis run card displays an isolated Client business view in its own session', { timeout: 15000 }, async t => {
  const { event, has, next, nodes, send, reply, close } = startTranscriptWorker(t);
  const half = { agentId: 'owner', pluginId: 'fixture', packageId: 'v1', pluginRunId: 'run42', name: 'Fixture', code: `
    styles.insert('.fixture { color: var(--fixture-accent); }');
    return { inject: ['slots', 'timer', 'theme'], apply(ctx) {
      ctx.theme.overrideTokens('fixture', { '--fixture-accent': { light: '#238000', dark: '#983000' } });
      ctx.slots.inject('tool.view.cordis', () => ctx.slots.register({ name: 'tool.view.cordis', key: 'self',
        inject: owner => ({ injectedOwner: owner }) }, function BusinessView({ pluginRunId, sessionId, injectedOwner, useSession, useSessionStatus }) {
        if (sessionId !== 'owner' || injectedOwner !== sessionId) throw new Error('Wrong Cordis business-view session');
        const [count, setCount] = React.useState(0);
        const status = useSessionStatus(statuses => {
          if (statuses.size !== 1 || !statuses.has(sessionId)) throw new Error('Wrong session-status scope');
          return statuses.get(sessionId);
        });
        const session = useSession(value => value);
        if (session.sessionId !== sessionId || session.openState !== 'open' || session.running !== status.running
          || session.hasMore || session.loadingOlder || session.pendingSubmissions.length) throw new Error('Wrong session snapshot');
        const pending = status.pendingInteraction;
        const [theme, setTheme] = React.useState(() => ctx.theme.getTheme());
        React.useEffect(() => ctx.on('theme/change', setTheme), []);
        const increment = React.createElement('button', { className: 'fixture', 'aria-label': 'Fixture command',
          onClick: async () => {
            await ctx.timeout(18);
            setCount(await host.call('fixture-increment', { count }));
          } }, pluginRunId + ' / ' + count + ' / ' + (pending ? pending.sessionId + ':' + pending.kind + ':' + pending.key
            : session.awaitingFirstTurn && session.promptAttempted ? 'starting' : session.running ? 'busy' : 'idle'));
        const settings = React.createElement('button', { 'aria-label': 'Update theme settings', onClick: () => {
          ctx.theme.setTheme('light');
          ctx.theme.setFontSize('text', 18);
          ctx.theme.setFontFamily('code', 'Test Face, monospace');
        } }, theme.preference + ' / ' + theme.fontSizes.text + ' / ' + theme.fontSizes.code
          + ' / ' + (theme.fontFamilies.code || 'default'));
        return React.createElement('div', null, increment, settings);
      }));
    } };
  ` };
  const argsRaw = JSON.stringify({ pluginId: 'fixture', packageId: 'v1', mode: 'run' });
  const block = { kind: 'tool-result', name: 'cordis_run', callId: 'run', argsRaw, seq: 5, subCalls: [], isError: false,
    call: { name: 'cordis_run', argsRaw },
    content: [{ type: 'text', text: 'Saved result' }],
    meta: { pluginId: 'fixture', packageId: 'v1', pluginRunId: 'run42' } };
  const selected = serial => send({ kind: 'show', serial, dark: true, sessionStatus: { running: false },
    session: serial === 1 ? 'owner' : 'neighbor', workspace: 'C:/fixture' });
  const card = serial => send({ kind: 'upsert', serial, card: { key: 'run', block } });
  const inventory = (request, rows) => reply(request, { ok: true, value: rows });
  const onCard = (text, serial = 1) => next(message => message.key === 'run' && message.serial === serial && has(message, text));
  selected(1);
  card(1);
  inventory(await next(message => message.kind === 'cordisInventoryRequest'), [{ agentId: 'owner', pluginId: 'fixture',
    packages: [{ packageId: 'v1', hasClientHalf: true }], activeRun: { packageId: 'v1', pluginRunId: 'run42' } }]);
  await onCard('Client 待激活');
  const themeSettings = { preference: 'system', fontSize: 14, codeFontSize: 12, terminalFontSize: 13,
    textFontFamily: '', codeFontFamily: '', terminalFontFamily: '' };
  send({ kind: 'cordisClientLoad', request: 42, half, themeSettings });
  const loaded = await next(message => message.kind === 'cordisClientLoaded' && message.request === 42);
  assert.equal(loaded.result.ok, true, JSON.stringify(loaded));
  const frame = await onCard('run42 / 0 / idle');
  assert(has(frame, 'system / 14 / 12 / default'));
  const button = nodes(frame).find(node => node.label === 'Fixture command');
  assert.equal(button.style.color, 0x983000ff);
  const readClick = async count => {
    const call = await next(message => message.kind === 'cordisClientInvoke');
    assert.deepEqual([call.pluginId, call.pluginRunId, call.method, call.args],
      ['fixture', 'run42', 'fixture-increment', { count }]);
    return call;
  };
  const finishClick = (call, value) => reply(call, { ok: true, value: { ok: true, value } });
  event(button, 'click');
  finishClick(await readClick(0), 1);
  await onCard('run42 / 1');
  send({ kind: 'cordisClientRetract', pluginId: 'fixture', pluginRunId: 'earlier' });
  event(button, 'click');
  const pending = await readClick(1);
  send({ kind: 'sessionStatus', serial: 2, status: { running: true, pendingInteraction: { kind: 'approval', key: 'foreign' } } });
  send({ kind: 'sessionStatus', status: { running: true, pendingInteraction: { kind: 'approval', key: 'permit-1' } } });
  const waiting = await next(message => {
    assert(!has(message, 'foreign'));
    return message.key === 'run' && message.serial === 1 && has(message, 'run42 / 1 / owner:approval:permit-1');
  });
  assert(nodes(waiting).some(node => node.id === button.id));
  send({ kind: 'appearance', dark: false });
  const light = await next(message => message.key === 'run' && message.serial === 1 && has(message, 'run42 / 1')
    && nodes(message).some(node => node.id === button.id && node.style.color === 0x238000ff));
  assert(has(light, '运行中'));
  finishClick(pending, 2);
  const active = await onCard('run42 / 2');
  assert(has(active, '运行中'));
  assert(nodes(active).some(node => node.id === button.id && node.style.color === 0x238000ff));
  send({ kind: 'sessionStatus', status: { running: true, promptAttempted: true, awaitingFirstTurn: true } });
  await onCard('run42 / 2 / starting');
  send({ kind: 'sessionStatus', status: { running: true, promptAttempted: true, awaitingFirstTurn: false } });
  await onCard('run42 / 2 / busy');
  send({ kind: 'sessionStatus', status: { running: false } });
  await onCard('run42 / 2 / idle');
  send({ kind: 'appearance', dark: true });
  const beforeEdit = await next(message => message.key === 'run' && message.serial === 1 && has(message, 'run42 / 2')
    && nodes(message).some(node => node.id === button.id && node.style.color === 0x983000ff));
  event(nodes(beforeEdit).find(node => node.label === 'Update theme settings'), 'click');
  const themeWrite = async (key, value) => {
    const write = await next(message => message.kind === 'cordisThemeSettings');
    assert.deepEqual(write.edits, [{ op: 'set', path: [key], value }]);
    return write;
  };
  reply(await themeWrite('preference', 'light'), { ok: true, value: { ...themeSettings, preference: 'light' } });
  const saved = { ...themeSettings, preference: 'light', fontSize: 18 };
  reply(await themeWrite('fontSize', 18), { ok: true, value: saved });
  reply(await themeWrite('codeFontFamily', '"Test Face", monospace'), { ok: false, section: saved });
  const configured = await onCard('light / 18 / 12 / default');
  assert(nodes(configured).some(node => node.id === button.id && node.style.color === 0x238000ff));
  event(button, 'click');
  const late = await next(message => message.kind === 'cordisClientInvoke');
  assert.deepEqual(late.args, { count: 2 });
  card(1);
  inventory(await next(message => message.kind === 'cordisInventoryRequest' && message.serial === 1),
    [{ agentId: 'owner', pluginId: 'fixture', packages: [{ packageId: 'v1', hasClientHalf: true }] }]);
  const stopped = await onCard('待激活');
  assert(!has(stopped, 'run42 / 2'));
  selected(2);
  card(2);
  inventory(await next(message => message.kind === 'cordisInventoryRequest' && message.serial === 2), []);
  reply(late, { ok: true, value: { ok: true, value: 3 } });
  send({ kind: 'cordisClientLoad', serial: 2, request: 43, half });
  const foreign = await next(message => message.kind === 'cordisClientLoaded' && message.request === 43);
  assert.equal(foreign.result.ok, false);
  await close();
});

test('Cordis only resumes an already authorized request in the selected inventory', { timeout: 12000 }, async t => {
  const { next, send, reply, close } = startTranscriptWorker(t);
  const tool = { kind: 'tool-result', name: 'cordis_run', callId: 'run', seq: 5, argsRaw: '{}', subCalls: [],
    call: { name: 'cordis_run', argsRaw: '{}' }, content: [], isError: false };
  const pending = (agentId, pluginId, approvalRequestId, requiresApproval) => ({ agentId, pluginId, packages: [],
    latestRun: { packageId: 'v1', approvalRequestId, requiresApproval,
      status: requiresApproval ? 'awaiting-approval' : 'starting-host' } });
  const inventory = [pending('owner', 'one', 'authorized', false), pending('owner', 'two', 'needs-consent', true),
    pending('other', 'three', 'foreign', false)];
  let permitted = true;
  const read = predicate => next(message => {
    if (message.kind === 'cordisClientResume') {
      assert(permitted, 'duplicate automatic activation');
      assert.equal(message.approvalRequestId, 'authorized');
      permitted = false;
    }
    return predicate(message);
  });
  send({ kind: 'show', session: 'owner', workspace: 'C:/fixture' });
  send({ kind: 'upsert', card: { key: 'run', block: tool } });
  reply(await read(message => message.kind === 'cordisInventoryRequest'), { ok: true, value: inventory });
  const resumed = await read(message => message.kind === 'cordisClientResume');
  reply(resumed, { ok: true, value: { accepted: true } });
  send({ kind: 'upsert', card: { key: 'run', block: tool } });
  reply(await read(message => message.kind === 'cordisInventoryRequest'), { ok: true, value: inventory });
  send({ kind: 'upsert', card: { key: 'observe', block: { name: 'read', callId: 'observe', phase: 'start', argsRaw: '{}', subCalls: [] } } });
  await read(message => message.key === 'observe');
  await close();
});

test('stock transcript tool cards preserve disclosure and render nested calls and file results', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const call = { callId: 'command-1', name: 'fixture', argsRaw: '{"query":"tool-card-fixture"}', subCalls: [] };
  const upsert = (block, serial = 1) => send({ serial, kind: 'upsert', card: { key: block.callId, block } });
  const disclosure = frame => nodes(frame).find(node => node.tag === 'button' && node.events.includes('click'));

  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true });
  upsert({ ...call, phase: 'preparing', argsRaw: '{"query":"partial-fixture' });
  await next(frame => frame.key === call.callId);
  upsert({ ...call, phase: 'start' });
  const running = await next(frame => nodes(frame).some(n => n.label === '运行中') && disclosure(frame));
  assert(!has(running, '运行中'), 'hidden status stays out of the visible line');
  event(disclosure(running), 'key', { key: 'Enter' });
  const opened = await next(frame => frame.key === call.callId);
  assert(nodes(opened).some(node => node.text?.includes('"query": "tool-card-fixture"')),
    JSON.stringify(nodes(opened).map(node => node.text).filter(Boolean)));

  const result = { ...call, kind: 'tool-result', call: { name: call.name, argsRaw: call.argsRaw },
    content: [{ type: 'text', text: 'settled-fixture-output' }], isError: false };
  const path = 'C:/fixture/probe.txt';
  const argsRaw = '{"file_path":"probe.txt","offset":3}';
  const child = { callId: 'child-1', parentCallId: call.callId, name: 'fixture-child', argsRaw, subCalls: [],
    phase: 'start' };
  const readResult = { callId: 'read-1', name: 'read', argsRaw, subCalls: [],
    kind: 'tool-result', call: { name: 'read', argsRaw }, isError: false,
    content: [{ type: 'text', text: '<path>' + path + '</path>\n<type>file</type>\n<content>\nfile-body-fixture\n</content>' }],
    meta: { path, offset: 3, lines: [{ number: 3, text: 'file-body-fixture' }], totalLines: 3 } };
  upsert({ ...result, subCalls: [child] });
  const finished = await next(frame => has(frame, 'settled-fixture-output'));
  assert(has(finished, 'fixture-child'));
  upsert(readResult);
  const file = await next(frame => frame.key === readResult.callId);
  const read = nodes(file).find(node => node.tag === 'button' && node.label === '读取');
  assert(read, 'stock read view');
  event(read, 'click');
  const expanded = await next(frame => has(frame, '3  file-body-fixture'));
  event(read, 'click');
  await next(frame => frame.key === readResult.callId && !has(frame, '3  file-body-fixture'));
  assert(has(expanded, 'probe.txt'));

  const files = Array.from({ length: 6 }, (_, index) => ({
    path: 'C:/fixture/output-' + index + '.md', seq: 14, index, description: 'Delivered ' + index,
  }));
  const key = 'deliverables:1';
  send({ kind: 'upsert', card: { key, files } });
  const collapsed = await next(frame => frame.key === key);
  assert(has(collapsed, 'Delivered 0') && !has(collapsed, 'Delivered 4'));
  const expand = nodes(collapsed).find(node => node.label?.includes('6') && node.tag === 'button');
  assert(expand);
  event(expand, 'click');
  const all = await next(frame => frame.key === key && has(frame, 'Delivered 5'));
  const preview = nodes(all).find(node => node.label?.includes('output-5.md') && node.tag === 'button');
  assert(preview);
  event(preview, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'file'),
    { kind: 'file', serial: 1, card: key, path: files[5].path });

  send({ serial: 2, kind: 'show', session: 's2', workspace: 'C:/fixture', dark: true });
  upsert({ ...result, content: [{ type: 'text', text: 'stale-result' }] });
  upsert({ ...call, phase: 'start' }, 2);
  const switched = await next(frame => frame.kind === 'card');
  assert.equal(switched.serial, 2);
  assert(!has(switched, 'stale-result') && !has(switched, 'settled-fixture-output'));
  await close();
});

test('stock presented file controls use committed coordinates to list applications and show the file location',
  { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true });
  const key = 'deliverables:2';
  send({ kind: 'upsert', card: { key, files: [{ path: '结果.md', seq: 17, index: 2 }] } });
  const info = await next(frame => frame.kind === 'presentedFile');
  assert.equal(info.operation, 'host');
  send({ kind: 'reply', request: info.request, result: { status: 200,
    body: { name: 'Windows', available: true, fileManager: 'explorer' } } });
  const catalog = await next(frame => frame.kind === 'presentedFile');
  assert.deepEqual(catalog, { kind: 'presentedFile', serial: 1, request: catalog.request,
    operation: 'applications', card: key, seq: 17, index: 2 });
  const icon = 'data:image/svg+xml;base64,' + Buffer.from(
    '<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><rect width="14" height="14"/></svg>',
  ).toString('base64');
  send({ kind: 'reply', request: catalog.request, result: { status: 200,
    body: [{ id: 'editor', name: 'Fixture Editor', default: true, icon }] } });
  const control = (frame, label) => nodes(frame).find(node => node.tag === 'button' && node.label === label);
  const ready = await next(frame => control(frame, '用 Fixture Editor 打开'));
  assert(nodes(ready).some(node => node.image?.source === icon));
  event(control(ready, '更多打开方式'), 'click');
  const menu = await next(frame => nodes(frame).some(node => node.portal) && has(frame, '显示文件位置'));
  const reveal = nodes(menu).find(node => node.domRole === 'menuitemradio' && has({ tree: node }, '显示文件位置'));
  assert(reveal);
  event(reveal, 'click');
  const launch = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'launch');
  assert.deepEqual(launch, { kind: 'presentedFile', serial: 1, request: launch.request,
    operation: 'launch', card: key, seq: 17, index: 2, action: 'reveal', application: null });
  send({ kind: 'reply', request: launch.request, result: { status: 204, body: null } });
  const idle = await next(frame => frame.key === key && control(frame, '用 Fixture Editor 打开')?.disabled === false);
  event(control(idle, '更多打开方式'), 'click');
  const reopened = await next(frame => nodes(frame).some(node => node.portal) && has(frame, 'Fixture Editor（默认）'));
  const editor = nodes(reopened).find(node => node.domRole === 'menuitemradio'
    && has({ tree: node }, 'Fixture Editor（默认）'));
  event(editor, 'click');
  const chosen = await next(frame => frame.kind === 'presentedFile' && frame.operation === 'launch');
  assert.deepEqual(chosen, { kind: 'presentedFile', serial: 1, request: chosen.request,
    operation: 'launch', card: key, seq: 17, index: 2, action: 'open', application: 'editor' });
  send({ kind: 'reply', request: chosen.request, result: { status: 204, body: null } });
  await close();
});

test('stock transcript file menu obtains file bytes and submits native Save As for the same target',
  { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const file = { path: '报告 1.txt', line: null, seq: 17, index: 0 };
  const card = 'deliverables:1';
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true });
  send({ kind: 'upsert', card: { key: card, files: [file] } });
  const ready = await next(frame => frame.key === card);
  const preview = nodes(ready).find(node => node.label?.includes(file.path) && node.pointerEvents?.includes('contextMenu'));
  assert(preview);
  event(preview, 'contextMenu');
  assert.deepEqual(await next(frame => frame.kind === 'fileMenuTarget'), {
    kind: 'fileMenuTarget', serial: 1, card, path: file.path,
  });

  send({ kind: 'showFileMenu', menu: 9, file });
  const inputs = new Set();
  while (inputs.size < 3) {
    const request = await next(frame => frame.kind === 'fileMenuRequest');
    assert.equal(request.menu, 9);
    const value = {
      stat: { absolutePath: 'C:/fixture/' + file.path, size: 11 },
      canOpen: true,
      applications: [],
    }[request.operation];
    assert.notEqual(value, undefined);
    inputs.add(request.operation);
    send({ kind: 'reply', request: request.request, result: { ok: true, value } });
  }
  const menu = await next(frame => frame.key === 'transcript-file-menu' && has(frame, '另存为'));
  const save = nodes(menu).find(node => node.domRole === 'menuitemradio' && has({ tree: node }, '另存为'));
  assert(save && !save.disabled);
  event(save, 'click');
  const read = await next(frame => frame.kind === 'fileMenuRequest');
  assert.deepEqual({ operation: read.operation, menu: read.menu }, { operation: 'read', menu: 9 });
  send({ kind: 'reply', request: read.request, result: { ok: true, value: Buffer.from('hello world').toString('base64') } });
  const write = await next(frame => frame.kind === 'fileMenuRequest');
  assert.deepEqual({ operation: write.operation, menu: write.menu, download: write.download },
    { operation: 'save', menu: 9, download: false });
  send({ kind: 'reply', request: write.request, result: { ok: true,
    value: { status: 'saved', path: 'C:/fixture/selected.txt' } } });
  assert(await next(frame => frame.kind === 'fileMenuNotice' && frame.menu === 9));
  assert(await next(frame => frame.kind === 'fileMenuDismissed' && frame.menu === 9));

  send({ kind: 'showFileMenu', menu: 10, file });
  const stat = await next(frame => frame.kind === 'fileMenuRequest');
  assert.equal(stat.operation, 'stat');
  send({ kind: 'reply', request: stat.request, result: { ok: true,
    value: { absolutePath: 'C:/fixture/' + file.path, size: 11 } } });
  const refresh = await next(frame => frame.kind === 'fileMenuRequest');
  assert.equal(refresh.operation, 'applications');
  send({ kind: 'reply', request: refresh.request, result: { ok: true, value: [] } });
  const copyMenu = await next(frame => frame.key === 'transcript-file-menu' && has(frame, '复制文件路径'));
  const copy = nodes(copyMenu).find(node => node.domRole === 'menuitemradio' && has({ tree: node }, '复制文件路径'));
  event(copy, 'click');
  const clipboard = await next(frame => frame.kind === 'fileMenuRequest');
  assert.deepEqual({ operation: clipboard.operation, menu: clipboard.menu }, { operation: 'copyPath', menu: 10 });
  send({ kind: 'reply', request: clipboard.request, result: { ok: true } });
  assert(await next(frame => frame.kind === 'fileMenuDismissed' && frame.menu === 10));
  await close();
});

test('stock file menu opens a line in the original floating document preview', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const file = { path: './资料/更新 1.md', line: 3 };
  const absolute = 'C:/fixture/资料/更新 1.md';
  const settings = { kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true };
  send(settings);
  send({ kind: 'showFileMenu', menu: 20, file });
  const results = { stat: { absolutePath: absolute, size: 128 }, canOpen: true, applications: [] };
  for (let i = 0; i < 3; i++) {
    const request = await next(frame => frame.kind === 'fileMenuRequest');
    assert(Object.hasOwn(results, request.operation));
    send({ kind: 'reply', request: request.request, result: { ok: true, value: results[request.operation] } });
    delete results[request.operation];
  }
  const menu = await next(frame => frame.key === 'transcript-file-menu' && has(frame, '浮窗'));
  const item = nodes(menu).find(node => node.domRole === 'menuitemradio' && has({ tree: node }, '浮窗'));
  assert(item && !item.disabled);
  event(item, 'click');
  const opened = await next(frame => frame.kind === 'fileMenuRequest');
  assert.equal(opened.operation, 'float');
  assert.equal(opened.line, 3);
  assert.match(decodeURI(opened.address), /^dsh-resource:\/\/file\/session\/s1\/.*资料\/更新 1\.md$/);
  send({ kind: 'showFilePreview', preview: 20, file, absolute, address: opened.address });
  send({ kind: 'fileMenuResult', request: opened.request, ok: true });
  const page = async (offset, text, eof) => {
    const request = await next(frame => frame.kind === 'filePreviewRequest');
    assert.equal(request.preview, 20);
    assert.equal(request.offset, offset);
    send({ kind: 'reply', request: request.request, result: { ok: true, value: {
      offset, text, eof, lines: text.split('\n').length, absolutePath: absolute, version: 'v1',
    } } });
  };
  await page(1, '第一行\n第二行', false);
  await page(3, '目标行 🐟\n最后一行', true);
  let frame = await next(frame => frame.key === 'floating-file-preview:20' && has(frame, '目标行 🐟'));
  assert(nodes(frame).some(node => node.previewLine === 3 && has({ tree: node }, '目标行 🐟')));
  assert(!nodes({ tree: nodes(frame).find(node => node.previewLine === 3) }).some(node => node.text === '\n'));
  assert.equal(nodes(frame).find(node => node.previewBody).style.lineHeightScale, 1.6);
  assert(nodes(frame).filter(node => !node.text).every(node => typeof node.previewBody === 'boolean'
    && typeof node.previewWrap === 'boolean'));
  assert(has(frame, '更新 1.md'));
  assert(nodes(frame).some(node => node.nativeSlot === 'file-preview-title-grip'));
  assert(nodes(frame).some(node => node.nativeSlot === 'file-preview-corner-grip'));
  const reload = nodes(frame).find(node => node.label === '重新读取文件');
  assert(reload);
  event(reload, 'click');
  await page(1, '第一行\n第二行\n刷新后的第三行', true);
  frame = await next(frame => frame.key === 'floating-file-preview:20' && has(frame, '刷新后的第三行'));
  event(nodes(frame).find(node => node.label === '关闭浮窗'), 'click');
  assert.equal((await next(frame => frame.kind === 'filePreviewClose')).preview, 20);
  await close();
});

test('stock floating Markdown pages from native scroll geometry and refreshes after a file change',
  { timeout: 12000 }, async t => {
    const { event, next, nodes, send, close } = startTranscriptWorker(t);
    const preview = 21;
    const file = { path: 'journal.md', line: null };
    const absolute = 'C:/fixture/journal.md';
    const address = 'dsh-resource://file/session/s1/journal.md';
    send({ kind: 'show', session: 's1', workspace: 'C:/fixture' });
    send({ kind: 'showFilePreview', preview, file, address, absolute });
    const request = (offset) => next(frame => frame.kind === 'filePreviewRequest'
      && frame.preview === preview && frame.offset === offset);
    const reply = ({ request }, value) => send({ kind: 'reply', request, result: { ok: true, value } });
    const frame = text => next(frame => frame.key === `floating-file-preview:${preview}`
      && nodes(frame).some(node => node.markdown?.includes(text)));
    const first = '# Markdown 原包';
    reply(await request(1), { offset: 1, text: first, lines: 1, eof: false, version: 'v1' });
    const body = nodes(await frame(first)).find(node => node.previewBody);
    event(body, 'geometry', { top: 220, height: 420, viewportHeight: 200 });
    reply(await request(2), { offset: 2, text: '滚动加载', lines: 1, eof: true, version: 'v1' });
    await frame('滚动加载');

    reply(await request(undefined), { absolutePath: absolute, version: 'v2' });
    reply(await request(1), { offset: 1, text: '# 文件变化后自动刷新', lines: 1, eof: true, version: 'v2' });
    await frame('文件变化后自动刷新');
    send({ kind: 'closeFilePreview' });
    await close();
  });

test('stock floating image projects native geometry and zoom and uses its workspace image menu',
  { timeout: 12000 }, async t => {
    const { event, next, nodes, send, close } = startTranscriptWorker(t);
    const preview = 22;
    const file = { path: '图 片.png', line: null };
    const absolute = `C:/fixture/${file.path}`;
    const address = 'dsh-resource://file/session/s1/' + encodeURIComponent(file.path);
    const source = 'dshr-preview-image:22:1';
    const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jx0YAAAAASUVORK5CYII=';
    send({ kind: 'show', session: 's1', workspace: 'C:/fixture' });
    send({ kind: 'showFilePreview', preview, file, address, absolute });
    const request = await next(frame => frame.kind === 'filePreviewRequest');
    assert.equal(request.preview, preview);
    assert.equal(request.image, true);
    send({ kind: 'reply', request: request.request, result: { ok: true, value: {
      absolutePath: absolute, data: png, eof: true, offset: 0, version: '1', source, width: 800, height: 400,
    } } });
    const frame = predicate => next(frame => frame.key === `floating-file-preview:${preview}` && predicate(nodes(frame)));
    const image = items => items.find(node => node.image?.source === source);
    let items = nodes(await frame(items => items.some(node => node.zoomScroll)));
    const scroll = items.find(node => node.zoomScroll);
    event(scroll, 'geometry', { x: 30, y: 70, left: 0, top: 0, width: 424, height: 290, viewport: 424, viewportHeight: 290 });
    items = nodes(await frame(items => image(items)?.style.width === 400));
    assert.equal(image(items).style.height, 200);
    assert.equal(image(items).image.drag, true);
    event(image(items), 'pointerDown', { detail: { clientX: 180, clientY: 210, buttons: 1 } });
    event(image(items), 'dragStart', { ticket: 90 });
    const drag = await next(frame => frame.kind === 'startImageDrag');
    assert.equal(drag.source, source);
    assert.equal(drag.ticket, 90);
    send({ kind: 'reply', request: drag.request, result: { started: true } });
    event(image(items), 'pointerUp', { detail: { clientX: 180, clientY: 210, buttons: 0 } });
    event(items.find(node => node.zoomFrame), 'pointerMove', { detail: { clientX: 180, clientY: 342, buttons: 0 } });
    const label = '放大';
    const zoomIn = items => items.find(node => node.label === label);
    items = nodes(await frame(items => zoomIn(items)));
    event(zoomIn(items), 'click');
    items = nodes(await frame(items => image(items)?.style.width === 600));
    event(scroll, 'geometry', { x: 30, y: 70, left: 0, top: 0, width: 624, height: 324, viewport: 424, viewportHeight: 290 });
    event(image(items), 'pointerDown', { detail: { clientX: 230, clientY: 270, buttons: 1 } });
    event(image(items), 'dragStart', { ticket: 91 });
    event(items.find(node => node.zoomFrame), 'pointerMove', { detail: { clientX: 180, clientY: 250, buttons: 1 } });
    const pannedLeft = await next(frame => frame.kind === 'startImageDrag' || frame.kind === 'scroll' && frame.horizontal?.left === 50);
    assert.equal(pannedLeft.kind, 'scroll');
    assert.equal(pannedLeft.id, scroll.id);
    const pannedTop = await next(frame => frame.kind === 'scroll' && frame.horizontal?.top === 20);
    assert.equal(pannedTop.id, scroll.id);
    event(image(items), 'pointerUp', { detail: { clientX: 180, clientY: 250, buttons: 0 } });
    event(image(items), 'contextMenu');
    const target = await next(frame => frame.kind === 'previewImageMenuTarget');
    assert.equal(target.card, 'preview:22');
    assert.equal(target.url, source);
    assert.equal(target.mediaType, 'image/png');
    send({ kind: 'showFileMenu', menu: 23, image: { sessionId: 's1', path: file.path, url: source, mediaType: target.mediaType } });
    const item = frame => nodes(frame).find(node => node.domRole === 'menuitemradio' && nodes({ tree: node }).some(child => child.text === '复制图片'));
    event(item(await next(frame => frame.key === 'transcript-file-menu' && item(frame))), 'click');
    const read = await next(frame => frame.kind === 'fileMenuRequest');
    assert.equal(read.operation, 'readClipboardImage');
    send({ kind: 'reply', request: read.request, result: { ok: true, value: png } });
    const copy = await next(frame => frame.kind === 'fileMenuRequest');
    assert.equal(copy.operation, 'copyImage');
    send({ kind: 'reply', request: copy.request, result: { ok: true } });
    await next(frame => frame.kind === 'fileMenuDismissed');
    send({ kind: 'closeFilePreview' });
    await close();
  });

test('PDF and Office file menus support docked and floating previews', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture' });
  for (const [menu, path] of [[31, 'Notes.PDF'], [32, 'Review.docx'], [33, 'Budget.xlsx']]) {
    const item = (frame, label) => nodes(frame).find(node => node.domRole === 'menuitemradio' && has({ tree: node }, label));
    send({ kind: 'showFileMenu', menu, file: { path } });
    for (let index = 0; index < (menu === 31 ? 3 : 2); index++) {
      const frame = await next(frame => frame.kind === 'fileMenuRequest');
      assert.equal(frame.menu, menu);
      const value = { stat: { absolutePath: `C:/fixture/${path}` }, canOpen: true, applications: [] }[frame.operation];
      assert.notEqual(value, undefined);
      send({ kind: 'reply', request: frame.request, result: { ok: true, value } });
    }
    const frame = await next(frame => frame.key === 'transcript-file-menu' && item(frame, '在侧边栏打开'));
    assert(item(frame, '在浮窗中打开'));
    event(item(frame, '在侧边栏打开'), 'click');
    const opened = await next(frame => frame.kind === 'fileMenuRequest');
    assert.equal(opened.operation, 'sidebar');
    send({ kind: 'reply', request: opened.request, result: { ok: true } });
    await next(frame => frame.kind === 'fileMenuDismissed');
  }
  await close();
});

test('stock image menus copy normalized PNG and send original attachment saves to the native host',
  { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const attachmentId = 'sha256:' + '0'.repeat(64);
  const image = { attachmentId, name: '照片.jpg', width: 120, height: 80 };
  const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jx0YAAAAASUVORK5CYII=';
  const item = (frame, label) => nodes(frame).find(node => node.domRole === 'menuitemradio' && has({ tree: node }, label));
  const request = async (menu, operation) => {
    const frame = await next(frame => frame.kind === 'fileMenuRequest');
    assert.equal(frame.menu, menu);
    assert.equal(frame.operation, operation);
    return frame;
  };
  const ready = () => next(frame => frame.key === 'transcript-file-menu' && item(frame, '复制图片'));
  const result = ({ request }, value, ok = true) => send({ kind: 'reply', request, result: { ok, value } });
  const dismissed = menu => next(frame => frame.kind === 'fileMenuDismissed' && frame.menu === menu);
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true });
  send({ kind: 'upsert', card: { key: 'user:1', content: [{ type: 'image', attachment: image }] } });
  const thumbnail = await next(frame => frame.key === 'user:1'
    && nodes(frame).some(node => node.label?.includes(image.name) && node.pointerEvents?.includes('contextMenu')));
  event(nodes(thumbnail).find(node => node.pointerEvents?.includes('contextMenu')), 'contextMenu');
  assert.deepEqual(await next(frame => frame.kind === 'imageMenuTarget'), {
    kind: 'imageMenuTarget', serial: 1, card: 'user:1', attachmentId,
  });

  send({ kind: 'showFileMenu', menu: 11, image });
  const attachmentMenu = await ready();
  assert(item(attachmentMenu, '下载') && item(attachmentMenu, '另存为'));
  event(item(attachmentMenu, '复制图片'), 'click');
  result(await request(11, 'readClipboardImage'), png);
  result(await request(11, 'copyImage'));
  await dismissed(11);

  for (const [menu, label, download] of [[12, '另存为', false], [13, '下载', true]]) {
    send({ kind: 'showFileMenu', menu, image });
    event(item(await ready(), label), 'click');
    const save = await request(menu, 'save');
    assert.equal(save.download, download);
    result(save, { status: 'cancelled' });
    await dismissed(menu);
  }

  const path = '照片.jpg';
  send({ kind: 'showFileMenu', menu: 14, file: { path } });
  const routes = { stat: { absolutePath: 'C:/fixture/' + path }, canOpen: true, applications: [] };
  for (let index = 0; index < 3; index++) {
    const frame = await next(frame => frame.kind === 'fileMenuRequest');
    assert.equal(frame.menu, 14);
    assert(Object.hasOwn(routes, frame.operation));
    result(frame, routes[frame.operation]);
    delete routes[frame.operation];
  }
  event(item(await ready(), '复制图片'), 'click');
  result(await request(14, 'readClipboardImage'), png);
  result(await request(14, 'copyImage'));
  await dismissed(14);
  await close();
});

test('stock FileDrag Client routes a transcript image and its lightbox through the host', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const attachmentId = 'sha256:' + '3'.repeat(64);
  const image = { attachmentId, name: '原始照片.jpg', width: 120, height: 80 };
  const source = 'dshr-tool-image:' + attachmentId;
  const key = 'user:7';
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture' });
  send({ kind: 'upsert', card: { key, content: [{ type: 'image', attachment: image }] } });
  const frame = await next(frame => frame.key === key && nodes(frame).some(node => node.image?.source === source));
  const thumbnail = nodes(frame).find(node => node.image?.source === source);
  const verify = async (node, ticket, started) => {
    assert.equal(node.image.drag, true);
    event(node, 'pointerDown', { detail: { buttons: 1 } });
    event(node, 'dragStart', { ticket });
    const drag = await next(frame => frame.kind === 'startImageDrag');
    assert.deepEqual(drag, { kind: 'startImageDrag', serial: 1, request: drag.request, ticket, source });
    send({ kind: 'reply', request: drag.request, result: { started } });
    event(node, 'pointerUp', { detail: { buttons: 0 } });
  };
  await verify(thumbnail, 1, true);
  const button = nodes(frame).find(node => node.label?.includes(image.name) && node.tag === 'button');
  event(button, 'click');
  const portal = await next(frame => frame.key === key && nodes(frame).some(node => node.portal));
  const lightbox = nodes(portal).find(node => node.portal);
  await verify(nodes({ tree: lightbox }).find(node => node.image?.source === source), 2, false);
  const toast = await next(frame => frame.kind === 'card' && frame.key === 'transcript-file-drag' && nodes(frame).some(node => node.portal));
  assert(has(toast, '拖'));
  await close();
});

test('stock user text renders references and quotes with session-local credential reveal', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'user:1';
  const marker = 'sk-fixtureTOKEN1abcdefghijklm';
  const settings = { kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true,
    fontSize: 16, maskCredentials: true, referenceUi: true, messageQuotes: true };
  const card = { key, content: [{ type: 'text', text: '首行 @"notes/read me.md" @旧会话 ' + marker + '\n\n> 原版引文\n\n末行' }],
    sessionLabels: ['旧会话'] };
  const control = (frame, label) => nodes(frame).find(node => node.tag === 'button' && node.label === label);
  const upsert = (card, serial = 1) => send({ kind: 'upsert', card, serial });
  send(settings);
  upsert(card);
  const probe = await next(frame => frame.kind === 'referenceStat');
  assert.equal(probe.path, 'notes/read me.md');
  send({ kind: 'reply', request: probe.request, result: { ok: true } });
  const hidden = await next(frame => frame.key === key && control(frame, 'read me.md'));
  assert(nodes(hidden).some(node => node.inlineFlow));
  assert(nodes(hidden).some(node => node.inlineRun));
  assert(has(hidden, '原版引文') && has(hidden, '旧会话') && has(hidden, '末行'));
  assert(!JSON.stringify(hidden).includes(marker));
  event(control(hidden, 'read me.md'), 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'resource'),
    { kind: 'resource', serial: 1, address: 'dsh-resource://file/session/s1/C:/fixture/notes/read%20me.md' });
  const reveal = control(hidden, '显示密钥');
  event(reveal, 'click');
  const shown = await next(frame => frame.key === key && has(frame, marker));
  event(control(shown, '隐藏密钥'), 'click');
  await next(frame => frame.key === key && !has(frame, marker));
  upsert({ key: 'user:2', content: [{ type: 'text', text: '> 内嵌凭据 ' + marker }] });
  const quoted = await next(frame => frame.key === 'user:2');
  assert(control(quoted, '显示密钥'));
  assert(!JSON.stringify(quoted).includes(marker));
  event(reveal, 'click');
  await next(frame => frame.key === key && has(frame, marker));
  send({ ...settings, serial: 2, session: 's2' });
  upsert(card, 2);
  const pending = await next(frame => frame.key === key && frame.serial === 2);
  assert(!control(pending, 'read me.md'));
  const staleProbe = await next(frame => frame.kind === 'referenceStat' && frame.serial === 2);
  event(reveal, 'click');
  send({ ...settings, serial: 3 });
  upsert(card, 3);
  const restored = await next(frame => frame.key === key);
  assert.equal(restored.serial, 3);
  assert(control(restored, '显示密钥') && !has(restored, marker));
  if (staleProbe) {
    const missing = await next(frame => frame.kind === 'referenceStat' && frame.serial === 3);
    send({ kind: 'reply', serial: 2, request: staleProbe.request, result: { ok: true } });
    send({ kind: 'reply', serial: 3, request: missing.request,
      result: { ok: false, error: { code: 'workspace-file/not-found' } } });
    event(control(restored, '显示密钥'), 'click', { serial: 3 });
    const checked = await next(frame => frame.key === key && has(frame, marker));
    assert(!control(checked, 'read me.md'));
  }
  send({ ...settings, serial: 4, maskCredentials: false, referenceUi: false, messageQuotes: false });
  upsert(card, 4);
  const disabled = await next(frame => frame.key === key);
  assert(has(disabled, marker) && !control(disabled, '显示密钥') && !control(disabled, 'read me.md'));
  await close();
});

test('stock quote action commits only the current transcript selection', { timeout: 12000 }, async t => {
  const { event, next, nodes, send, close } = startTranscriptWorker(t);
  const settings = { kind: 'show', session: 's1', workspace: 'C:/fixture', messageQuotes: true };
  send(settings);
  const label = frame => nodes(frame).find(node => node.label === '引用文本');
  send({ kind: 'quoteSelection', selection: 7, text: '首段 🐈\n第二段' });
  let frame = await next(frame => frame.key === 'transcript-quote' && label(frame));
  assert(nodes(frame).some(node => node.portal && node.style.positionAnchor === 'transcript-quote'));
  event(label(frame), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'quoteInsert'), { serial: 1, kind: 'quoteInsert', selection: 7 });
  assert.equal((await next(frame => frame.kind === 'quoteDismiss')).selection, 7);

  send({ kind: 'quoteSelection', selection: 8, text: '新选区' });
  frame = await next(frame => frame.key === 'transcript-quote' && label(frame));
  const stale = label(frame);
  send({ ...settings, serial: 2, session: 's2' });
  event(stale, 'click');
  send({ kind: 'quoteSelection', serial: 2, selection: 9, text: '当前会话' });
  await next(frame => {
    assert.notEqual(frame.kind, 'quoteInsert');
    return frame.key === 'transcript-quote' && frame.serial === 2 && label(frame);
  });
  send({ kind: 'quoteEscape', serial: 2 });
  assert.deepEqual(await next(frame => frame.kind === 'quoteDismiss'), { serial: 2, kind: 'quoteDismiss', selection: 9 });
  await close();
});

test('stock assistant nodes update Markdown and preserve reasoning disclosure on settlement', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true, fontSize: 17 });
  const upsert = (key, text, options = {}) => send({
    kind: 'upsert', card: { key, assistant: { text, ...options } },
  });
  const markdown = frame => nodes(frame).find(node => node.markdown !== undefined);
  const reasoning = 'assistant:0';
  upsert(reasoning, '<sign', { reasoning: true, running: true });
  let frame = await next(frame => frame.key === reasoning);
  assert(!has(frame, '<sign') && !has(frame, '思考'));
  const title = '<signature>provider-signature</signature>\n分析标题\n\n分析内容';
  upsert(reasoning, title, { reasoning: true, running: true });
  frame = await next(frame => frame.key === reasoning && has(frame, '分析标题'));
  const toggle = nodes(frame).find(node => node.tag === 'button' && node.label === '思考');
  assert(toggle?.events.includes('click'));
  assert(!JSON.stringify(frame).includes('provider-signature') && !markdown(frame));
  event(toggle, 'key', { key: 'Enter' });
  frame = await next(frame => frame.key === reasoning && markdown(frame));
  assert.equal(markdown(frame).markdown, '分析标题\n\n分析内容');
  assert(markdown(frame).markdownStreaming && markdown(frame).markdownCompact);
  upsert(reasoning, title, { reasoning: true });
  frame = await next(frame => frame.key === reasoning && markdown(frame)?.markdownStreaming === false);
  assert.equal(markdown(frame).markdown, '分析标题\n\n分析内容');
  assert.equal(nodes(frame).find(node => node.label === '思考').id, toggle.id);

  const reply = 'assistant:1';
  upsert(reply, '**首段**', { running: true });
  frame = await next(frame => frame.key === reply);
  assert.equal(markdown(frame).markdown, '**首段**');
  assert(markdown(frame).markdownStreaming && !markdown(frame).markdownCompact);
  const mdId = markdown(frame).id;
  const complete = '**首段**\n\n[文件](./notes.md)';
  upsert(reply, complete, { interrupted: true });
  frame = await next(frame => frame.key === reply && has(frame, '已停止'));
  assert.equal(markdown(frame).markdown, complete);
  assert.equal(markdown(frame).id, mdId);
  assert.equal(markdown(frame).markdownStreaming, false);
  await close();
});

test('stock Chat fence layers choose diff and settled math in the hosted assistant Markdown', { timeout: 12000 }, async t => {
  const { event, next, nodes, send, close } = startTranscriptWorker(t);
  const key = 'assistant:10';
  const seat = 'conversation.chat.markdown.fence';
  const fences = [
    { lang: 'rust', code: '  let value = "测试";' },
    { lang: 'patch', code: '@@\n-old\n+new' },
    { lang: 'diff', code: '-before\n+after' },
    { lang: 'math', code: 'x^2' },
  ];
  const text = ['段落', ...fences.map(fence => `\`\`\`${fence.lang}\n${fence.code}\n\`\`\``), '结尾'].join('\n\n');
  const show = (serial, session) => send({ kind: 'show', serial, session, workspace: 'C:/fixture', dark: true });
  const put = (serial, running) => send({ kind: 'upsert', serial,
    card: { key, assistant: { text, running, markdownFences: { text, fences } } } });
  const markdown = frame => nodes(frame).find(node => node.markdown === text);
  const bodies = frame => markdown(frame).children.map(child => flatten(child).find(node => node.fenceBody).fenceBody);
  const button = (frame, index, label) => flatten(markdown(frame).children[index])
    .find(node => node.tag === 'button' && node.label === label);

  show(1, 'first');
  put(1, true);
  let frame = await next(frame => frame.key === key && markdown(frame));
  assert(markdown(frame).children.every(child => child.seat === seat));
  assert.deepEqual(bodies(frame), [false, true, true, false].map(diff => ({ kind: 'code', diff, wrapped: true })));
  const copy = button(frame, 1, '复制');
  event(copy, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'copy'), { serial: 1, kind: 'copy', text: fences[1].code });
  frame = await next(frame => frame.key === key && button(frame, 1, '已复制'));
  const wrap = button(frame, 0, '取消自动换行');
  event(wrap, 'click');
  frame = await next(frame => frame.key === key && button(frame, 0, '自动换行'));
  assert.equal(bodies(frame)[0].wrapped, false);
  assert(flatten(markdown(frame).children[0]).some(node => node.style?.nativeHorizontalScroll));
  assert.equal(bodies(frame)[1].wrapped, true);

  put(1, false);
  frame = await next(frame => frame.key === key && markdown(frame)?.markdownStreaming === false);
  assert.equal(button(frame, 0, '自动换行').id, wrap.id);
  assert.deepEqual(bodies(frame).at(-1), { kind: 'math' });
  assert(!button(frame, 3, '复制'));

  const reasoning = 'assistant:11';
  send({ kind: 'upsert', card: { key: reasoning, assistant: {
    text: '<signature>provider-signature</signature>\r\n' + text,
    reasoning: true, markdownFences: { text, fences },
  } } });
  frame = await next(frame => frame.key === reasoning && nodes(frame).some(node => node.label === '思考'));
  event(nodes(frame).find(node => node.label === '思考'), 'key', { key: 'Enter' });
  frame = await next(frame => frame.key === reasoning && markdown(frame)?.markdownCompact);
  assert.deepEqual(bodies(frame).at(-1), { kind: 'math' });
  assert(!JSON.stringify(frame.tree).includes('provider-signature'));

  show(2, 'second');
  event(copy, 'click', { serial: 1 });
  put(2, false);
  frame = await next(frame => {
    assert.notEqual(frame.kind, 'copy');
    return frame.serial === 2 && frame.key === key && markdown(frame);
  });
  assert(button(frame, 0, '取消自动换行'));
  await close();
});

test('stock sent message cards display files and images and route copy, branch and rating actions', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close, reply: sendReply } = startTranscriptWorker(t);
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true, fontSize: 14 });
  const attachmentId = 'sha256:' + '0'.repeat(64);
  const image = { attachmentId, name: 'fixture.png', width: 120, height: 80 };
  const content = [
    { type: 'text', text: '验证复制' }, { type: 'file', attachment: { name: '已发送.txt', bytes: 30 } },
    { type: 'image', attachment: image },
  ];
  const user = 'user:1';
  const button = (frame, label) => nodes(frame).find(node => node.tag === 'button' && node.label === label);
  const upsert = card => send({ kind: 'upsert', card });
  const imageSource = 'dshr-tool-image:' + attachmentId;
  upsert({ key: user, content });
  let frame = await next(frame => frame.key === user && nodes(frame).some(node => node.image?.source === imageSource));
  assert(has(frame, 'TXT 30B') && has(frame, '已发送.txt'));
  const thumbnail = nodes(frame).find(node => node.tag === 'button' && node.label?.includes('fixture.png'));
  assert(thumbnail && thumbnail.style.width === 64 && thumbnail.style.height === 64);
  event(thumbnail, 'click');
  frame = await next(frame => frame.key === user && nodes(frame).some(node => node.portal));
  const preview = nodes(frame).find(node => node.portal);
  event(nodes({ tree: preview }).find(node => node.image?.source === imageSource), 'contextMenu');
  assert.equal((await next(frame => frame.kind === 'imageMenuTarget')).card, user);
  event(preview, 'key', { key: 'Escape' });
  frame = await next(frame => frame.key === user && !nodes(frame).some(node => node.portal));
  event(button(frame, '复制'), 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'copy'), { kind: 'copy', serial: 1, text: '验证复制' });

  upsert({ key: 'assistant-image:2:0', assistant: { image } });
  frame = await next(frame => frame.key === 'assistant-image:2:0' && nodes(frame).some(node => node.image?.source === imageSource));
  assert(nodes(frame).some(node => node.tag === 'button' && node.style.width === 120 && node.style.height === 80));
  assert.equal(nodes(frame).find(node => node.image?.source === imageSource).image.drag, true);
  event(nodes(frame).find(node => node.pointerEvents?.includes('contextMenu')), 'contextMenu');
  assert.equal((await next(frame => frame.kind === 'imageMenuTarget')).card, 'assistant-image:2:0');

  const tool = 'tool:image';
  const argsRaw = '{"file_path":"fixture.png"}';
  upsert({ key: tool, block: { callId: 'image', name: 'read_image', argsRaw, subCalls: [],
    kind: 'tool-result', call: { name: 'read_image', argsRaw }, isError: false,
    content: [
      { type: 'text', text: '<path>C:/fixture/fixture.png</path>\n<type>image</type>\n<content>\nimage fixture\n</content>' },
      { type: 'image', attachment: { ...image, bytes: 150, mediaType: 'image/png' } },
    ],
    meta: { path: 'C:/fixture/fixture.png' },
  } });
  frame = await next(frame => frame.key === tool);
  event(nodes(frame).find(node => node.tag === 'button' && node.events.includes('click')), 'click');
  frame = await next(frame => frame.key === tool && nodes(frame).some(node => node.image?.source === imageSource));
  assert.equal(nodes(frame).find(node => node.image?.source === imageSource).image.drag, true);
  event(nodes(frame).find(node => node.label?.includes(image.name) && node.pointerEvents?.includes('contextMenu')), 'contextMenu');
  assert.equal((await next(frame => frame.kind === 'imageMenuTarget')).card, tool);

  const key = 'reply:3';
  const reply = { text: '可分支回复', canFork: true, forkAt: 12, feedbackId: 'reply-id' };
  upsert({ key, reply });
  frame = await next(frame => frame.key === key);
  const branch = button(frame, '在新对话中分支');
  assert(branch?.events.includes('click'));
  event(branch, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'branch'), { kind: 'branch', serial: 1, card: key, seq: 12 });
  const positive = button(frame, '好的回答');
  assert(positive);
  event(positive, 'click');
  const request = operation => next(frame => frame.kind === 'feedbackRequest' && frame.operation === operation);
  const respond = (frame, value) => sendReply(frame, { ok: true, value });
  const list = await request('list');
  assert.deepEqual(list.args, { sessionId: 's1' });
  respond(list, { ok: true, value: { items: [] } });
  const feedbackFrame = () => next(frame => frame.key === 'feedback' && nodes(frame).some(node => node.domRole === 'dialog'));
  frame = await feedbackFrame();
  const category = nodes(frame).find(node => node.tag === 'button' && nodes({ tree: node }).some(child => child.text === '任务结果'));
  const editor = nodes(frame).find(node => node.input);
  event(category, 'click');
  event(editor, 'change', { value: '  回复反馈验证  ' });
  frame = await next(frame => frame.key === 'feedback' && nodes(frame).some(node => node.input?.value === '  回复反馈验证  '));
  const submit = nodes(frame).find(node => node.tag === 'button' && nodes({ tree: node }).some(child => child.text === '提交'));
  event(submit, 'click');
  const put = await request('put');
  assert.deepEqual(put.args, { sessionId: 's1', messageId: 'reply-id', rating: 'positive',
    ifVersion: null, category: 'task-result', note: '回复反馈验证' });
  respond(put, { ok: true, value: { messageId: 'reply-id', rating: 'positive', version: 'v1' } });
  await next(frame => frame.key === 'feedback' && has(frame, '感谢你的反馈'));
  upsert({ key, reply: { ...reply, forkAt: null } });
  frame = await next(frame => frame.key === key && !button(frame, '在新对话中分支')?.events.includes('click'));
  event(button(frame, '取消标记'), 'click');
  const deleted = await request('delete');
  assert.deepEqual(deleted.args, { sessionId: 's1', messageId: 'reply-id', ifVersion: 'v1' });
  respond(deleted, { ok: true, value: null });
  await next(frame => frame.key === key && !!button(frame, '好的回答'));
  send({ kind: 'showFeedback' });
  frame = await feedbackFrame();
  event(nodes(frame).find(node => node.input), 'change', { value: '会话反馈验证' });
  frame = await next(frame => frame.key === 'feedback' && nodes(frame).some(node => node.input?.value === '会话反馈验证'));
  event(nodes(frame).find(node => node.tag === 'button' && nodes({ tree: node }).some(child => child.text === '提交')), 'click');
  const record = await request('record');
  assert.deepEqual(record.args, { sessionId: 's1', text: '会话反馈验证' });
  respond(record, { ok: true, value: { recorded: true } });
  await next(frame => frame.key === 'feedback' && has(frame, '感谢你的反馈'));

  send({ kind: 'showFeedback' });
  frame = await feedbackFrame();
  event(nodes(frame).find(node => node.input), 'change', { value: '仅属于第一个会话' });
  await next(frame => frame.key === 'feedback' && nodes(frame).some(node => node.input?.value === '仅属于第一个会话'));
  send({ kind: 'show', serial: 2, session: 's2', workspace: 'C:/fixture' });
  send({ kind: 'showFeedback', serial: 2 });
  frame = await next(frame => frame.key === 'feedback' && frame.serial === 2 && nodes(frame).some(node => node.input));
  assert.equal(nodes(frame).find(node => node.input).input.value, '');
  await close();
});

test('PDF pages use scoped native rasters, zoom and retire on tab replacement', { timeout: 12000 }, async t => {
  const { event, has, next, nodes, send, close } = startTranscriptWorker(t);
  send({ kind: 'show', session: 'owner', workspace: 'C:/fixture' });
  const show = preview => send({ kind: 'showFilePreview', preview, docked: true, paged: true, file: { path: 'Paper.PDF' },
    absolute: 'C:/fixture/Paper.PDF', address: 'dsh-resource://file/session/owner/Paper.PDF' });
  const pending = (preview, page) => next(row => row.kind === 'filePreviewRequest' && row.preview === preview && row.page === page);
  const result = ({ request, page }, source) => send({ kind: 'reply', request,
    result: { ok: true, value: { source, page, pages: 2, width: 1200, height: 1800 } } });
  const find = (row, label) => nodes(row).find(node => node.label === label);
  show(81);
  result(await pending(81, 0), 'dshr-preview-image:81:1');
  const first = await next(row => row.key === 'docked-file-preview:81' && has(row, '1 / 2'));
  assert(find(first, '上一页').disabled);
  event(find(first, '放大'), 'click');
  const large = await next(row => row.key === first.key && has(row, '125%'));
  assert.equal(nodes(large).find(n => n.image)?.style.widthFraction, 1.25);
  event(find(large, '下一页'), 'click');
  const old = await pending(81, 1);
  show(82);
  const active = await pending(82, 0);
  result(old, 'retired');
  result(active, 'dshr-preview-image:82:3');
  const current = await next(row => row.key === 'docked-file-preview:82' && has(row, '1 / 2'));
  assert.equal(nodes(current).find(n => n.image)?.image.source, 'dshr-preview-image:82:3');
  event(find(current, '下一页'), 'click');
  result(await pending(82, 1), 'dshr-preview-image:82:4');
  const second = await next(row => row.key === current.key && has(row, '2 / 2'));
  assert(find(second, '下一页').disabled);
  await close();
});

test('docked and floating document replies stay with their own tab and session', { timeout: 12000 }, async t => {
  const { next, nodes, send, close, event, has } = startTranscriptWorker(t);
  send({ kind: 'show', session: 'owner', workspace: 'C:/fixture' });
  const open = async (preview, docked, path) => {
    send({ kind: 'showFilePreview', preview, docked, file: { path }, absolute: 'C:/fixture/' + path,
      address: 'dsh-resource://file/session/owner/' + encodeURIComponent(path) });
    return next(row => row.kind === 'filePreviewRequest' && row.preview === preview && row.offset === 1);
  };
  const result = ({ request }, _docked, text) => send({ kind: 'reply', request,
    result: { ok: true, value: { offset: 1, lines: 1, text, eof: true, version: 'v1' } } });
  const floating = await open(8, false, 'floating.txt');
  const dock = await open(9, true, 'docked.txt');
  result(dock, true, 'docked body');
  const page = await next(row => row.key === 'docked-file-preview:9' && has(row, 'docked body'));
  assert(!nodes(page).some(n => n.portal));
  result(floating, false, 'floating body');
  const popup = await next(row => row.key === 'floating-file-preview:8' && has(row, 'floating body'));
  assert(nodes(popup).some(n => n.portal));
  event(nodes(page).find(n => n.label === '关闭文件'), 'click');
  assert.equal((await next(row => row.kind === 'filePreviewClose')).preview, 9);
  const old = await open(10, true, 'retired.txt');
  const current = await open(11, true, 'selected.txt');
  result(old, true, 'retired body');
  result(current, true, 'selected body');
  const selected = await next(row => has(row, 'retired body') || has(row, 'selected body'));
  assert.equal(selected.key, 'docked-file-preview:11');
  assert(!has(selected, 'retired body'));
  event(nodes(popup).find(n => n.label === '关闭浮窗'), 'click');
  assert.equal((await next(row => row.kind === 'filePreviewClose')).preview, 8);
  await close();
});

test('incremental seat publishing coalesces burst upserts, preserves appearance refresh, and re-emits evicted keys',
  { timeout: 12000 }, async t => {
  const { send, next, nodes, close } = startTranscriptWorker(t);
  const hasMarkdown = (frame, text) => nodes(frame).some(node => node.markdown?.includes(text));
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: false });
  for (let i = 1; i <= 4; i++) {
    send({ kind: 'upsert', card: { key: `assistant:${i}`, assistant: { text: `Message ${i}` } } });
  }
  const seen = new Map();
  for (let i = 1; i <= 4; i++) {
    const card = await next(frame => frame.kind === 'card' && frame.key.startsWith('assistant:') && !seen.has(frame.key));
    seen.set(card.key, card.tree);
  }
  assert.equal(seen.size, 4);
  assert(hasMarkdown({ tree: seen.get('assistant:3') }, 'Message 3'));

  // Updating card 2 must emit assistant:2 without re-emitting unchanged cards 1/3/4.
  send({ kind: 'upsert', card: { key: 'assistant:2', assistant: { text: 'Message 2 updated' } } });
  const updated = await next(frame => frame.kind === 'card');
  assert.equal(updated.key, 'assistant:2');
  assert(hasMarkdown(updated, 'Message 2 updated'));

  // Switching theme marks dirtyAll and re-emits mounted cards with updated styles.
  send({ kind: 'appearance', dark: true, theme: { dark: true } });
  const rethemed = new Set();
  for (let i = 1; i <= 4; i++) {
    const card = await next(frame => frame.kind === 'card' && frame.key.startsWith('assistant:'));
    rethemed.add(card.key);
  }
  assert.equal(rethemed.size, 4);

  // Evicting and re-upserting identical content re-emits because activeSeats cleaned frames.
  send({ kind: 'evict', key: 'assistant:1' });
  send({ kind: 'upsert', card: { key: 'assistant:4', assistant: { text: 'Message 4 updated' } } });
  assert.equal((await next(frame => frame.kind === 'card' && frame.key === 'assistant:4')).key, 'assistant:4');
  send({ kind: 'upsert', card: { key: 'assistant:1', assistant: { text: 'Message 1' } } });
  const reupserted = await next(frame => frame.kind === 'card' && frame.key === 'assistant:1');
  assert(hasMarkdown(reupserted, 'Message 1'));
  await close();
});

test('large DiffBlock caps rendered line nodes while Copy retains the full diff',
  { timeout: 12000 }, async t => {
  const { event, next, nodes, send, close } = startTranscriptWorker(t);
  const oldLines = Array.from({ length: 1800 }, (_, i) => `old line ${i}`).join('\n');
  const newLines = Array.from({ length: 1800 }, (_, i) => `new line ${i}`).join('\n');
  const argsRaw = JSON.stringify({ file_path: 'big.txt', old_string: oldLines, new_string: newLines });
  send({ kind: 'show', session: 's1', workspace: 'C:/fixture', dark: true });
  send({ kind: 'upsert', card: {
    key: 'tool:big-diff',
    block: {
      callId: 'c1', name: 'edit', kind: 'tool-result', isError: false,
      argsRaw,
      call: { name: 'edit', argsRaw },
      content: [{ type: 'text', text: 'Updated big.txt' }],
      meta: { path: 'C:/fixture/big.txt', diffs: [{ path: 'big.txt', oldText: oldLines, newText: newLines }] },
      subCalls: [],
    },
  } });
  let frame = await next(message => message.kind === 'card' && message.key === 'tool:big-diff');
  const toggle = nodes(frame).find(node => node.tag === 'button' && node.label === '编辑');
  assert.ok(toggle, 'expected edit disclosure button');
  event(toggle, 'click');
  frame = await next(message => message.kind === 'card' && message.key === 'tool:big-diff'
    && nodes(message).some(node => node.tag === 'pre'));
  const expand = nodes(frame).find(node => node.tag === 'button' && node.label && !node.label.includes('换行') && /展开|显示|其余|更多/.test(node.label));
  assert.ok(expand, 'expected expand button on collapsed diff block: ' + JSON.stringify(nodes(frame).filter(n => n.tag === 'button').map(b => b.label)));
  event(expand, 'click');
  frame = await next(message => message.kind === 'card' && message.key === 'tool:big-diff'
    && nodes(message).some(node => node.text?.includes('已省略')));
  const notice = nodes(frame).find(node => node.text?.includes('已省略'));
  assert.ok(notice, 'expected truncation notice for >1500 rich diff lines');
  const pre = nodes(frame).find(node => node.tag === 'pre');
  assert.ok(pre && pre.children.length <= 1502, `expected bounded <pre> children, got ${pre?.children.length}`);
  const copyButton = nodes(frame).find(node => node.tag === 'button' && node.label === '复制');
  assert.ok(copyButton, 'expected copy button');
  event(copyButton, 'click');
  const copied = await next(message => message.kind === 'copy');
  assert.ok(copied.text.includes('new line 1799'), 'copy text must keep full untruncated diff');
  await close();
});
