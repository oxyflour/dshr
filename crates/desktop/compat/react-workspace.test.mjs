import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { anchoredMenu, nodes, registryRelease, startHostedWorker, workspaceSnapshot } from './react-test-worker.mjs';

function startWorkspaceWorker(t) {
  const worker = startHostedWorker(t, 'workspace');
  const decode = message => {
    if (message.kind === 'cancel') return { kind: 'cancel', serial: message.serial, request: message.request };
    if (message.kind !== 'invoke') return message;
    assert.equal(message.service, 'workspace');
    const request = message.request === undefined ? {} : { request: message.request };
    return { kind: message.method, serial: message.serial, ...request, ...message.params };
  };
  return {
    ...worker,
    next: async predicate => decode(await worker.next(message => predicate(decode(message)))),
  };
}

test('stock shortcut reference opens, searches live bindings and restores its empty search', { timeout: 15000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const dialog = frame => find(frame, node => node.domRole === 'dialog' && node.label === '快捷键');
  const field = frame => nodes(dialog(frame)).find(node => node.nativeSlot === 'shortcut-search');
  const text = frame => nodes(dialog(frame)).map(node => node.text).filter(Boolean);
  const snapshot = workspaceSnapshot();
  send({ kind: 'show', snapshot });
  await next(message => message.kind === 'frame');
  send({ kind: 'shortcutReference' });
  let frame = await next(message => field(message));
  assert(dialog(frame).portal);
  assert.equal(field(frame).input.autoFocus, true);
  assert.deepEqual(text(frame).filter(label => ['Ctrl', '/', '快捷键速查'].includes(label)).slice(0, 3), ['快捷键速查', 'Ctrl', '/']);
  assert(text(frame).includes('重命名会话'));
  assert(text(frame).includes('Enter'));
  assert(!nodes(dialog(frame)).some(node => node.label?.startsWith('修改')));
  assert(!nodes(dialog(frame)).some(node => node.text === '恢复全部默认'));
  event(field(frame), 'change', { value: 'rename' });
  frame = await next(message => field(message)?.input.value === 'rename');
  assert(text(frame).includes('重命名会话'));
  assert(!text(frame).includes('搜索会话'));

  send({ kind: 'shortcutReference' });
  await next(message => message.kind === 'frame' && !dialog(message));
  send({ kind: 'shortcutReference' });
  frame = await next(message => field(message));
  assert.equal(field(frame).input.value, '');
  assert(text(frame).includes('搜索会话'));
  event(dialog(frame), 'key', { key: 'Escape' });
  await next(message => message.kind === 'frame' && !dialog(message));
  await close();
});

test('registry forms mount by identity, save through Core and disappear on disable', { timeout: 15000 }, async t => {
  registryRelease();
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const show = id => workspaceSnapshot({ sidebarSettings: { enabled: true, open: id != null }, settingsGeneration: id });
  const panel = frame => find(frame, node => node.seat === 'workspace.settings');
  const field = frame => nodes(panel(frame)).find(n => n.label === '对话字号 +');
  const section = { ns: 'ui-theme', revision: 9, value: { fontSize: 14 }, base: {}, user: {}, secrets: [],
    schema: { uid: 2, refs: { 1: { type: 'number', meta: { min: 10, max: 22 } },
      2: { type: 'object', meta: {}, dict: { fontSize: 1 } } } } };
  const chat = { ...section, ns: 'ui-chat', value: { transcriptView: 'standard' },
    schema: { uid: 4, refs: { 1: { type: 'const', value: 'standard', meta: {} },
      2: { type: 'const', value: 'compact', meta: {} }, 3: { type: 'union', list: [1, 2], meta: {} },
      4: { type: 'object', meta: {}, dict: { transcriptView: 3 } } } } };
  const display = { ...section, ns: 'action-cards', value: { enabled: true },
    schema: { uid: 2, refs: { 1: { type: 'boolean', meta: {} },
      2: { type: 'object', meta: {}, dict: { enabled: 1 } } } } };
  const describe = async (enabled, generation) => reply(await next(frame => frame.method === 'describe' && frame.generation === generation),
    { ok: true, value: { writable: true, namespaces: [section, chat, display] }, enabled });
  send({ kind: 'show', snapshot: show(80) });
  await describe(['theme', 'chat', 'action-cards', 'shortcuts'].map(n => '@deepseek-ai/dsh-client-ui-' + n), 80);
  const shown = await next(field);
  const labels = nodes(panel(shown)).map(node => node.text).filter(Boolean);
  for (const text of ['对话字号', '对话显示', '操作卡片']) {
    assert.equal(labels.filter(label => label === text).length, 1, JSON.stringify(labels));
  }
  assert(labels.some(text => text.includes('快捷键')), JSON.stringify(labels));
  event(field(shown), 'click');
  const write = await next(frame => frame.method === 'mutate');
  assert.deepEqual(write.input, { ns: 'ui-theme', expectedRevision: 9,
    ops: [{ op: 'set', path: ['fontSize'], value: 15 }] });
  reply(write, { ok: true, value: { ...section, value: { fontSize: 15 }, revision: 10 } });
  send({ kind: 'update', snapshot: show(null) });
  send({ kind: 'update', snapshot: show(81) });
  await describe(['@deepseek-ai/dsh-client-ui-theme-replacement'], 81);
  const disabled = await next(frame => nodes(panel(frame)).some(node => node.text === '通用设置'));
  assert(!field(disabled));
  await close();
});

test('stock shortcut reference uses a previously saved binding without modifying its file', { timeout: 15000 }, async t => {
  const home = await mkdtemp(join(tmpdir(), 'dshr-shortcuts-'));
  t.after(() => rm(home, { recursive: true, force: true }));
  const path = join(home, 'keybindings.json');
  const saved = JSON.stringify({ schemaVersion: 2, profiles: { 'desktop:windows': {
    'session.rename': { code: 'KeyJ', secondCode: 'KeyL', modifiers: ['control'] },
  } } }, null, 2);
  await writeFile(path, saved);
  const { close, send, find, next } = startWorkspaceWorker(t);
  send({ kind: 'show', snapshot: workspaceSnapshot(), shortcutHome: home });
  const { bindings } = await next(message => message.kind === 'shortcutBindings');
  assert.deepEqual(bindings.find(binding => binding.id === 'session.rename'),
    { id: 'session.rename', code: 'KeyJ', secondCode: 'KeyL', modifiers: ['control'], blocked: false });
  send({ kind: 'shortcutReference' });
  const dialog = frame => find(frame, node => node.domRole === 'dialog' && node.label === '快捷键');
  const frame = await next(message => dialog(message));
  assert(nodes(dialog(frame)).some(node => node.text === '重命名会话'));
  assert(!nodes(dialog(frame)).some(node => node.label?.startsWith('修改') || node.text === '恢复全部默认'));
  assert(!find(frame, node => node.seat === 'sidebar.shortcuts'));
  await close();
  assert.equal(await readFile(path, 'utf8'), saved);
});

test('stock Cordis footer uses a native above-anchor portal and sends exact version commands', { timeout: 15000 }, async t => {
  const { close, send, find, next, event, reply } = startWorkspaceWorker(t);
  const packageOf = (packageId, name) => ({ packageId, name, purpose: 'fixture', hasHostHalf: true, hasClientHalf: false });
  const owner = { agentId: 'a', pluginId: 'plugin-a', packages: [packageOf('v1', 'First'), packageOf('v2', 'Second')],
    currentPackageId: 'v1' };
  const other = { agentId: 'b', pluginId: 'plugin-b', packages: [packageOf('v3', 'Neighbor')],
    currentPackageId: 'v3', activeRun: { pluginRunId: 'r3', packageId: 'v3' } };
  const session = (id, selected) => ({ id, retainedBy: { mainView: Number(id === selected) } });
  const snapshot = selected => workspaceSnapshot({ cordisPanel: true, selected,
    sessions: { phase: 'ready', ids: ['a', 'b'], byId: { a: session('a', selected), b: session('b', selected) },
      projectionsBySession: {} } });
  let rows = [owner, other];
  const advance = predicate => next(message => {
    if (message.operation === 'cordisPanel' && message.command.kind === 'inventory') {
      reply(message, { ok: true, value: rows });
    }
    return predicate(message);
  });
  const action = kind => advance(message => message.operation === 'cordisPanel' && message.command.kind === kind);
  const { root, menu, dismissed } = anchoredMenu('sidebar.cordis');
  const trigger = frame => nodes(root(frame)).find(node => node.tag === 'button' && node.label === 'Cordis 插件');
  const button = (frame, label) => nodes(menu(frame)).find(node => node.tag === 'button' && node.label === label);
  const rowIds = frame => nodes(menu(frame)).filter(node => node.text?.startsWith('plugin-')).map(node => node.text);

  send({ kind: 'show', snapshot: snapshot('a') });
  let frame = await advance(message => trigger(message));
  assert(nodes(root(frame)).some(node => node.svg));
  assert(!menu(frame));
  event(trigger(frame), 'click');
  frame = await advance(message => menu(message));
  assert.equal(menu(frame).style.positionAnchor, root(frame).style.anchorName);
  assert.equal(menu(frame).style.positionAbove, true);
  assert.equal(menu(frame).label, 'Cordis 插件');
  assert.deepEqual(rowIds(frame), ['plugin-a', 'plugin-b']);
  assert(nodes(menu(frame)).some(node => node.text === '当前会话'));
  assert(nodes(menu(frame)).some(node => node.text === '其他会话'));

  const version = nodes(menu(frame)).find(node => node.tag === 'button' && nodes(node).some(part => part.text === 'First · v1'));
  event(version, 'click');
  frame = await advance(message => find(message, node => node.domRole === 'listbox'));
  const alternate = nodes(menu(frame)).find(node => node.domRole === 'option'
    && nodes(node).some(part => part.text === 'Second · v2'));
  event(alternate, 'click');
  frame = await advance(message => menu(message) && !find(message, node => node.domRole === 'listbox')
    && find(message, node => node.text === 'Second · v2'));
  event(button(frame, '运行'), 'click');
  const run = await action('run');
  assert.deepEqual(run.command, { kind: 'run', agentId: 'a', pluginId: 'plugin-a', packageId: 'v2', mode: 'update' });
  assert.equal(run.selection, 'a');
  const active = { ...owner, currentPackageId: 'v2', activeRun: { pluginRunId: 'r2', packageId: 'v2' } };
  rows = [active, other];
  reply(run, { ok: true, value: { ok: true, pluginRunId: 'r2' } });
  await advance(message => nodes(menu(message)).filter(node => node.label === '停止').length === 2);

  send({ kind: 'update', snapshot: snapshot('b') });
  frame = await advance(message => rowIds(message)[0] === 'plugin-b');
  event(button(frame, '停止'), 'click');
  const stop = await action('stop');
  assert.deepEqual(stop.command, { kind: 'stop', agentId: 'b', pluginId: 'plugin-b' });
  assert.equal(stop.selection, 'b');
  const stopped = { ...other, activeRun: undefined };
  rows = [active, stopped];
  reply(stop, { ok: true, value: { ok: true } });
  frame = await advance(message => button(message, '运行') && rowIds(message)[0] === 'plugin-b');

  event(button(frame, '移除'), 'click');
  const remove = await action('remove');
  assert.deepEqual(remove.command, { kind: 'remove', agentId: 'b', pluginId: 'plugin-b' });
  rows = [active];
  reply(remove, { ok: true, value: { ok: true } });
  frame = await advance(message => rowIds(message).length === 1 && rowIds(message)[0] === 'plugin-a');
  const triggerId = trigger(frame).id;
  event(menu(frame), 'key', { key: 'Escape' });
  await dismissed(advance, triggerId);
  await close();
});

test('stock Cordis panel declines original approvals and routes a selected Client run', { timeout: 15000 }, async t => {
  const { close, send, next, event, reply } = startWorkspaceWorker(t);
  const owner = { agentId: 'a', pluginId: 'plugin-client', packages: [{ packageId: 'client', name: 'Client fixture',
    purpose: 'fixture', hasHostHalf: false, hasClientHalf: true }] };
  let rows = [{ ...owner, latestRun: { status: 'awaiting-approval', approvalRequestId: 'approval-1', packageId: 'client' } }];
  const snapshot = workspaceSnapshot({ cordisPanel: true, selected: 'a' });
  const { menu } = anchoredMenu('sidebar.cordis');
  const part = (frame, predicate) => nodes(menu(frame)).find(predicate);
  const button = (frame, label) => part(frame, node => node.tag === 'button' && node.label === label);
  const advance = predicate => next(message => {
    if (message.operation === 'cordisPanel') {
      assert.notEqual(message.command.kind, 'run');
      if (message.command.kind === 'inventory') reply(message, { ok: true, value: rows });
    }
    return predicate(message);
  });
  send({ kind: 'show', snapshot });
  let frame = await advance(message => button(message, '拒绝'));
  event(button(frame, '拒绝'), 'click');
  const decline = await advance(message => message.operation === 'cordisPanel' && message.command.kind === 'decline');
  assert.equal(decline.selection, 'a');
  assert.deepEqual(decline.command, { kind: 'decline', requestId: 'approval-1' });
  rows = [owner];
  reply(decline, { ok: true, value: { accepted: true } });
  const trigger = message => nodes(message.tree).find(node => node.tag === 'button' && node.label === 'Cordis 插件');
  frame = await advance(message => trigger(message) && !menu(message));
  event(trigger(frame), 'click');
  frame = await advance(message => button(message, '运行'));
  event(button(frame, '运行'), 'click');
  const launch = await advance(message => message.operation === 'cordisPanel' && message.command.kind === 'runClient');
  assert.equal(launch.selection, 'a');
  assert.deepEqual(launch.command, { kind: 'runClient', agentId: 'a', pluginId: 'plugin-client', packageId: 'client', mode: 'run' });
  reply(launch, { ok: false, error: { message: 'Cordis Client 暂不可用。' } });
  await advance(message => part(message, node => node.text?.includes('Cordis Client 暂不可用。')));
  send({ kind: 'outside' });
  await advance(message => trigger(message) && !menu(message));
  await close();
});

test('stock Cordis approval buttons send the exact request and authorization scope', { timeout: 15000 }, async t => {
  const { close, send, next, event, reply } = startWorkspaceWorker(t);
  const { menu } = anchoredMenu('sidebar.cordis');
  const entry = { agentId: 'a', pluginId: 'plugin-client', packages: [{ packageId: 'client', name: 'Client fixture',
    purpose: 'fixture', hasHostHalf: false, hasClientHalf: true }] };
  for (const [serial, label, approveFutureVersions] of [[1, '仅允许此版本', false], [2, '允许此插件的后续版本', true]]) {
    const requestId = `approval-${serial}`;
    const snapshot = workspaceSnapshot({ cordisPanel: true, selected: 'a' });
    let rows = [{ ...entry, latestRun: { status: 'awaiting-approval', approvalRequestId: requestId, packageId: 'client' } }];
    const advance = predicate => next(message => {
      if (message.serial !== serial) return false;
      if (message.operation === 'cordisPanel' && message.command.kind === 'inventory') reply(message, { ok: true, value: rows });
      return predicate(message);
    });
    send({ kind: 'show', serial, snapshot });
    const pick = message => nodes(menu(message)).find(node => node.tag === 'button' && node.label === label);
    const frame = await advance(message => pick(message));
    event(pick(frame), 'click', { serial });
    const approval = await advance(message => message.operation === 'cordisPanel' && message.command.kind === 'approve');
    assert.equal(approval.selection, 'a');
    assert.deepEqual(approval.command, { kind: 'approve', requestId, approveFutureVersions });
    rows = [entry];
    reply(approval, { ok: true, value: { accepted: true } });
    await advance(message => message.kind === 'frame' && !menu(message));
  }
  await close();
});

test('stock quota notice is raised only for live ends and stays mounted across session switches', { timeout: 15000 }, async t => {
  const { close, send, find, next } = startWorkspaceWorker(t);
  const quotaSeat = frame => find(frame, node => node.seat === 'chat.quota-notice');
  const toast = frame => nodes(quotaSeat(frame)).find(node => node.portal && node.domRole === 'alert');
  const ended = (code, kind = 'error') => ({ type: 'turn/end', data: { reason: { kind, error: { code } } } });
  const append = (event, serial = 1) => send({ kind: 'chatAppend', serial, event });
  const snapshot = (selected, title) => workspaceSnapshot({ selected, expanded: { root: true },
    sessions: { phase: 'ready', ids: [selected], byId: { [selected]: { id: selected, cwd: 'C:/workspace', title,
      blank: false, updatedAt: 1, retainedBy: { mainView: 0 } } }, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', pinnedSessionIds: [], archivedSessionIds: [],
      items: [{ workspaceId: 'root', title: 'Work', path: 'C:/workspace', sessionIds: [selected] }] },
  });
  const rowFrame = title => next(frame => frame.kind === 'frame' && find(frame, node => node.text === title));
  send({ kind: 'show', snapshot: snapshot('first', 'Original session') });
  assert(!toast(await rowFrame('Original session')));
  append(ended('QUOTA'), 2);
  append(ended('RATE_LIMIT'));
  append(ended('QUOTA', 'aborted'));
  send({ kind: 'update', snapshot: { ...snapshot('first', 'History reopened'), history: [ended('QUOTA')] } });
  assert(!toast(await rowFrame('History reopened')));

  append(ended('QUOTA'));
  const live = toast(await next(frame => toast(frame)));
  assert(nodes(live).some(node => node.text === '当前请求的额度已用尽'));
  assert(nodes(live).some(node => node.svg));
  assert(!nodes(live).some(node => node.role === 'button'));
  send({ kind: 'update', snapshot: snapshot('second', 'Neighbor session') });
  assert.equal(toast(await rowFrame('Neighbor session')).id, live.id);

  append(ended('ACCOUNT_QUOTA'));
  const refreshed = toast(await next(frame => toast(frame) && toast(frame).id !== live.id));
  assert(nodes(refreshed).some(node => node.text === '当前请求的额度已用尽'));
  await next(frame => frame.kind === 'frame' && quotaSeat(frame) && !toast(frame));
  send({ kind: 'update', snapshot: { ...snapshot('first', 'Returned to history'), history: [ended('QUOTA')] } });
  assert(!toast(await rowFrame('Returned to history')));
  await close();
});

test('locked Schedule catalog drives one header, multiple task choices and the session row mark', { timeout: 15000 }, async t => {
  const { close, send, find, next, event, reply } = startWorkspaceWorker(t);
  const session = id => ({ id, cwd: 'C:/workspace', title: `Session ${id}`, blank: false, updatedAt: 1, retainedBy: { mainView: 0 } });
  const task = (id, owner, status = 'active') => ({ id, status, title: `Task ${id}`, kind: 'after',
    afterSeconds: 60, scheduledAt: '2099-01-01T00:00:00.000Z', target: { kind: 'session', sessionId: owner }, involvedSessionIds: [owner] });
  const original = workspaceSnapshot({
    expanded: { root: true },
    sessions: { phase: 'ready', ids: ['a', 'b'], byId: { a: session('a'), b: session('b') }, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', pinnedSessionIds: [], archivedSessionIds: [],
      items: [{ workspaceId: 'root', title: 'Work', path: 'C:/workspace', sessionIds: ['a', 'b'] }] },
  });
  const show = (sessionId, revision, kind = 'update') => send({ kind, snapshot: { ...original,
    selected: sessionId, schedule: { revision, session: sessionId },
  } });
  const result = (action, value) => reply(action, { ok: true, value });
  const { root: header, trigger, menu, assertOpen, dismissed } = anchoredMenu('schedule.header');
  const button = (frame, pattern) => nodes(menu(frame)).find(node => node.tag === 'button' && pattern.test(node.label ?? ''));
  const row = (frame, title) => find(frame, node => node.domRole === 'treeitem'
    && nodes(node).some(part => part.text === title));
  const icons = (frame, title) => nodes(row(frame, title)).filter(node => node.svg).length;
  const hoverOrigin = (frame, title) => find(frame, node => node.style?.anchorName?.startsWith('hover-card:')
    && node.children.some(child => child.id === row(frame, title)?.id));
  const hoverPreview = (frame, title) => nodes(hoverOrigin(frame, title)).find(node => node.portal);
  const first = task('daily', 'a');
  const second = task('weekly', 'a');
  const foreign = task('foreign', 'b', 'paused');
  show('a', 1, 'show');
  let before;
  const initial = await next(frame => {
    if (row(frame, 'Session a') && row(frame, 'Session b')) before = frame;
    return frame.operation === 'readScheduleCatalog';
  });
  before ??= await next(frame => row(frame, 'Session a') && row(frame, 'Session b'));
  result(initial, [first, foreign]);
  let frame = await next(frame => trigger(frame) && icons(frame, 'Session a') > icons(before, 'Session a'));
  assert(nodes(trigger(frame)).some(node => node.svg));
  assert.equal(icons(frame, 'Session b'), icons(before, 'Session b'));
  event(hoverOrigin(frame, 'Session a'), 'pointerEnter');
  frame = await next(frame => {
    assert.notEqual(frame.operation, 'readScheduleCatalog');
    return hoverPreview(frame, 'Session a');
  });
  const preview = hoverPreview(frame, 'Session a');
  assert.equal(preview.style.positionAnchor, hoverOrigin(frame, 'Session a').style.anchorName);
  assert.equal(preview.style.positionRight, true);
  assert(nodes(preview).some(node => node.text === 'Task daily'));
  assert(!nodes(preview).some(node => node.text === 'Task foreign'));
  const taskBody = nodes(preview).find(node => node.style?.flexDirection === 'column' && node.children.some(title =>
    title.style?.flattenText && title.children.some(text => text.text === 'Task daily')));
  assert.equal(taskBody?.style.gap, 2);
  assert.equal(taskBody.style.minWidth, 0);
  const timing = taskBody.children.find(node => nodes(node).some(part => part.tag === 'time'));
  assert(timing?.style.fullWidth && timing.style.flattenText);
  event(hoverOrigin(frame, 'Session a'), 'pointerLeave');
  frame = await next(frame => trigger(frame) && !hoverPreview(frame, 'Session a'));
  event(trigger(frame), 'click');
  assert.deepEqual(await next(frame => frame.operation === 'openScheduleTask'), {
    kind: 'action', serial: 1, operation: 'openScheduleTask', task: 'daily', session: 'a',
  });
  show('a', 2);
  const refreshed = await next(frame => frame.operation === 'readScheduleCatalog');
  result(refreshed, [first, second, foreign]);
  frame = await next(frame => trigger(frame)?.label.includes('2'));
  event(trigger(frame), 'click');
  frame = await next(frame => menu(frame));
  assertOpen(frame, 336, 420, 3);
  assert(nodes(menu(frame)).some(node => node.text === 'Task weekly'));
  assert(!nodes(menu(frame)).some(node => node.text === 'Task foreign'));
  const nextRun = nodes(menu(frame)).find(node => node.children.some(child => child.tag === 'time')
    && nodes(node).some(child => child.text?.includes('下次运行')));
  assert.equal(nextRun?.style.flexWrap, 'wrap');
  assert.equal(nextRun.style.gap, 4);
  assert.equal(nextRun.style.fontSize, 10);
  assert(!nextRun.style.flattenText && !nextRun.style.noWrap);
  event(button(frame, /Task daily/), 'key', { key: 'Escape' });
  await dismissed(next, trigger(frame).id);
  event(trigger(frame), 'key', { key: 'Enter' });
  frame = await next(frame => menu(frame));
  const remove = button(frame, /删除.*Task weekly/);
  assert(remove);
  event(remove, 'click');
  const deleted = await next(frame => frame.operation === 'deleteScheduleTask');
  assert.equal(deleted.session, 'a');
  assert.equal(deleted.task, 'weekly');
  show('b', 2);
  await next(frame => frame.kind === 'frame' && !header(frame));
  result(deleted, { id: 'weekly', deleted: true });
  const after = await next(frame => frame.operation === 'readScheduleCatalog');
  result(after, [first, foreign]);
  show('a', 2);
  frame = await next(frame => trigger(frame) && !trigger(frame).label.includes('2'));
  assert(!menu(frame));
  show('a', 3);
  const reading = await next(frame => frame.operation === 'readScheduleCatalog');
  show('b', 3);
  await next(frame => frame.kind === 'frame' && !header(frame));
  result(reading, [foreign]);
  await next(frame => frame.kind === 'frame' && row(frame, 'Session a')
    && !header(frame) && icons(frame, 'Session a') === icons(before, 'Session a'));
  await close();
});

test('locked job Clients stream output, resume and confirm stopping in the owning session', { timeout: 16000 }, async t => {
  const { close, send, find, next, reply: sendReply } = startWorkspaceWorker(t);
  const snapshot = workspaceSnapshot();
  const show = (session, kind) => send({ kind, snapshot: {
    ...snapshot, selected: session, jobSession: session,
    sessionHeader: { session, hideChrome: false, view: 'chat', tabs: true, trajectoryEnabled: true },
  } });
  const streams = new Map();
  const reply = (action, job) => {
    if (streams.get(action.command.stream)?.request === action.request) streams.delete(action.command.stream);
    sendReply(action, { job });
  };
  const job = { id: 'pwsh-first', kind: 'shell', label: 'Background fixture', status: 'running', startedAt: Date.now() - 1000,
    output: { earliest: 0, total: 26 } };
  const aside = frame => find(frame, node => node.seat === 'conversation.chat.aside');
  const operation = name => frame => frame.operation === 'jobCommand' && frame.command.operation === name;
  const observe = predicate => next(frame => {
    if (operation('next')(frame)) streams.set(frame.command.stream, frame);
    return predicate(frame);
  });

  show('owner', 'show');
  const roster = await observe(operation('list'));
  assert.equal(roster.session, 'owner');
  reply(roster, { frame: { type: 'rows', jobs: [job] } });
  const frame = await observe(frame => aside(frame) && nodes(aside(frame)).some(node => node.text?.includes(job.label)));
  assert(aside(frame));
  const retired = streams.values().next().value;
  show('next-session', 'update');
  const other = await observe(frame => operation('list')(frame) && frame.session === 'next-session');
  assert.notEqual(other.command.stream, roster.command.stream);
  if (retired) reply(retired, { frame: { type: 'rows', jobs: [{ ...job, label: 'Stale session job' }] } });
  reply(other, { frame: { type: 'rows', jobs: [{ ...job, id: 'pwsh-second', label: 'Next session job' }] } });
  await observe(frame => aside(frame) && nodes(aside(frame)).some(node => node.text?.includes('Next session job')));
  await close();
});

test('locked subagent catalog shows running children, nested branches and team tasks', { timeout: 15000 }, async t => {
  const { close, send, find, next } = startWorkspaceWorker(t);
  const direct = { id: 'one', label: 'Direct helper', name: 'one', createdAt: 1, mode: 'continuable' };
  const nested = { id: 'two', label: 'Nested helper', createdAt: 2, mode: 'one-shot' };
  const tree = {
    root: { state: 'ready', values: { subagentCatalog: [direct] } },
    one: { state: 'ready', values: { subagentCatalog: [nested] } },
    two: { state: 'ready', values: { subagentCatalog: [], subagentTiming: { lastTurnCompleted: true } } },
  };
  const workspace = workspaceSnapshot();
  const team = { enabled: true, tasks: [{ id: 'task', subject: 'Shared task', status: 'in_progress', description: 'Task detail' }] };
  const refresh = (enabled, running, kind = 'update', visible = true) => send({ kind, snapshot: {
    ...workspace, selected: visible ? 'root' : 'different',
    sessionHeader: { session: visible ? 'root' : 'different', hideChrome: false, view: 'chat', tabs: true, trajectoryEnabled: true },
    subagentCatalog: visible ? { session: 'root', enabled, entries: [direct], running, projections: tree, team } : null,
  } });
  const aside = frame => find(frame, node => node.seat === 'conversation.chat.aside');
  refresh(true, ['one'], 'show');
  const frame = await next(frame => aside(frame) && nodes(aside(frame)).some(node => node.text?.includes('Direct helper')));
  assert(nodes(aside(frame)).some(node => node.text?.includes('Direct helper')));
  refresh(true, [], 'update', false);
  await next(frame => frame.kind === 'frame' && (!aside(frame) || !nodes(aside(frame)).some(node => node.text?.includes('Direct helper'))));
  await close();
});

test('three header menus can mount together, replace a hover menu, and retire on session switch', { timeout: 12000 }, async t => {
  const { close, send, find, next, event, reply } = startWorkspaceWorker(t);
  const schedules = anchoredMenu('schedule.header');
  const header = frame => find(frame, node => node.seat === 'conversation.session.header');
  const aside = frame => find(frame, node => node.seat === 'conversation.chat.aside');
  const tasks = ['Daily', 'Weekly'].map(id => ({ id, title: id, status: 'active', kind: 'after', afterSeconds: 60,
    scheduledAt: '2099-01-01T00:00:00.000Z', target: { kind: 'session', sessionId: 'owner' }, involvedSessionIds: ['owner'] }));
  send({ kind: 'show', snapshot: workspaceSnapshot({ selected: 'blank',
    sessionHeader: { session: 'blank', hideChrome: true, view: 'chat', tabs: false, trajectoryEnabled: false } }) });
  await next(frame => header(frame));
  send({ kind: 'update', snapshot: workspaceSnapshot({ selected: 'owner', jobSession: 'owner',
    sessionHeader: { session: 'owner', hideChrome: false, view: 'chat', tabs: true, trajectoryEnabled: true },
    schedule: { session: 'owner', revision: 1 },
    subagentCatalog: { session: 'owner', enabled: true, running: [], projections: null, team: null,
      entries: [{ id: 'child', mode: 'one-shot', label: 'Child fixture', createdAt: 1 }] },
  }) });
  const frame = await next(frame => {
    if (frame.operation === 'readScheduleCatalog') reply(frame, { ok: true, value: tasks });
    if (frame.operation === 'jobCommand' && frame.command.operation === 'list') {
      const job = { id: 'background', kind: 'shell', label: 'Job fixture', status: 'running', startedAt: Date.now(),
        output: { earliest: 0, total: 0 } };
      reply(frame, { job: { frame: { type: 'rows', jobs: [job] } } });
    }
    return schedules.trigger(frame) && header(frame) && aside(frame);
  });
  const tabs = nodes(header(frame)).filter(node => node.domRole === 'tab');
  assert.equal(tabs.length, 2);
  event(tabs[1], 'click');
  assert.deepEqual(await next(frame => frame.operation === 'selectTranscriptView'), {
    kind: 'action', serial: 1, operation: 'selectTranscriptView', session: 'owner', view: 'trajectory',
  });
  send({ kind: 'update', snapshot: workspaceSnapshot({ selected: 'other' }) });
  await next(frame => frame.kind === 'frame' && !schedules.root(frame) && !aside(frame));
  await close();
});

test('locked sidebar registers the original session, plugin and schedule navigation', { timeout: 12000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, selected: null, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  const refresh = (active, allowed, kind = 'update', collapsed = false) => send({ kind, snapshot: {
    ...snapshot, sidebarNavigation: { width: 250, start: allowed, plugins: allowed, schedules: allowed, active, collapsed },
  } });
  const nav = frame => find(frame, node => node.seat === 'sidebar.navigation');
  const caption = frame => find(frame, node => node.seat === 'sidebar.caption');
  const toggle = frame => find(frame, node => node.nativeSlot === 'left-sidebar-toggle');
  const buttons = node => nodes(node).filter(node => node.tag === 'button');
  const rows = frame => {
    const ws = find(frame, node => node.seat === 'sidebar.workspaces');
    const st = find(frame, node => node.seat === 'sidebar.settings');
    const excluded = new Set([...(ws ? nodes(ws) : []), ...(st ? nodes(st) : [])]);
    return buttons(nav(frame)).filter(node => !excluded.has(node)
      && node.style.height !== 28 && node.style.height !== 24
      && nodes(node).some(child => child.text));
  };
  refresh(null, true, 'show');
  let frame = await next(frame => rows(frame).length === 4);
  let [start, plugins, schedules] = rows(frame);
  assert.equal(start.label, '新建会话');
  assert.equal(plugins.label, '插件');
  assert.match(schedules.label, /任务/);
  assert.equal(start.style.height, 38);
  assert.notEqual(start.style.hoverColor, start.style.backgroundColor);
  const parentOf = (root, target) => nodes(root).find(node => node.children?.includes(target));
  for (const button of buttons(nav(frame))) {
    if (button.label === '新建会话' && !nodes(button).some(child => child.text) && button.style.height === undefined) continue;
    const hover = button.style.hoverColor ?? parentOf(nav(frame), button)?.style.hoverColor;
    assert.equal(typeof hover, 'number', button.label);
  }
  const workspaces = find(frame, node => node.seat === 'sidebar.workspaces');
  for (const label of ['搜索会话', '视图选项', '添加工作区']) {
    assert.equal(typeof buttons(workspaces).find(node => node.label === label)?.style.hoverColor, 'number', label);
  }
  for (const row of [start, plugins, schedules]) {
    assert(nodes(row).some(node => node.svg));
    assert.equal(row.style.alignItems, 'center');
    assert.equal(row.style.flexGrow, false);
    assert.equal(row.disabled, false);
    assert.equal(row.selected, false);
  }
  event(start, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'startSidebarSession' });
  event(plugins, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'selectSidebarPanel', id: 'plugins' });
  refresh('plugins', true);
  frame = await next(frame => rows(frame)[1]?.selected);
  assert.equal(typeof rows(frame)[1].style.backgroundColor, 'number');
  schedules = rows(frame)[2];
  event(schedules, 'key', { key: ' ' });
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'selectSidebarPanel', id: 'schedules' });
  refresh('schedules', true);
  frame = await next(frame => rows(frame)[2]?.selected);
  assert.equal(rows(frame)[1].selected, false);
  event(rows(frame)[2], 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'selectSidebarPanel', id: 'schedules' });
  refresh(null, false);
  frame = await next(frame => rows(frame).length === 4 && rows(frame).every(row => row.disabled && !row.selected));
  for (const row of rows(frame)) event(row, 'click');
  refresh(null, true);
  const wide = await next(frame => {
    assert.notEqual(frame.kind, 'action', 'disabled navigation handled a click');
    return toggle(frame) && rows(frame).some(row => !row.disabled);
  });
  const wideToggle = toggle(wide);
  assert.match(wideToggle.label, /收起/);
  assert(nodes(wideToggle).some(node => node.svg));
  event(wideToggle, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'toggleLeftSidebar' });
  refresh(null, true, 'update', true);
  const narrow = await next(frame => caption(frame) && buttons(caption(frame)).length === 2);
  assert.equal(nav(narrow), undefined);
  assert.equal(find(narrow, node => node.seat === 'sidebar.workspaces'), undefined);
  const [opener, newSession] = buttons(caption(narrow));
  assert.equal(opener.id, wideToggle.id);
  assert.equal(opener.label, '打开侧边栏');
  assert.equal(newSession.label, '新建会话');
  assert.equal(newSession.style.width, 28);
  assert.equal(newSession.style.height, 28);
  assert.equal(newSession.style.borderColor, undefined);
  event(newSession, 'key', { key: ' ' });
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'startSidebarSession' });
  event(opener, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), { kind: 'action', serial: 1, operation: 'toggleLeftSidebar' });
  refresh(null, false, 'update', true);
  await next(frame => caption(frame) && buttons(caption(frame)).length === 1);
  send({ kind: 'openSearch' });
  refresh(null, true);
  const clearSearch = frame => find(frame, node => node.label === '清除搜索');
  const reopened = await next(frame => nav(frame) && clearSearch(frame));
  assert.equal(toggle(reopened).id, wideToggle.id);
  event(clearSearch(reopened), 'click');
  await next(frame => nav(frame) && !clearSearch(frame));
  refresh(null, true, 'update', true);
  await next(frame => caption(frame));
  refresh(null, true);
  assert.equal(clearSearch(await next(frame => nav(frame))), undefined);
  await close();
});

test('locked sidebar More renders entry customization and dispatches the original Creator draft', { timeout: 12000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const update = (selected, sidebar = {}, kind = 'update') => send({ kind, snapshot: workspaceSnapshot({
    selected, sidebarNavigation: { width: 250, start: true, plugins: true, schedules: true, ...sidebar },
  }) });
  const more = frame => find(frame, node => node.label === '更多');
  const menu = frame => find(frame, node => node.portal && node.style.positionAnchor === 'sidebar-panel-more');
  const action = (frame, text) => nodes(menu(frame)).find(node => node.domRole === 'menuitem'
    && nodes(node).some(child => child.text === text));
  const byLabel = (frame, label) => find(frame, node => node.label === label);
  const dismiss = async id => {
    let focused = false;
    await next(frame => {
      if (frame.kind === 'focus' && frame.id === id) focused = true;
      return focused && more(frame) && !menu(frame);
    });
  };
  update('root', {}, 'show');
  let frame = await next(frame => more(frame));
  const trigger = more(frame);
  assert(nodes(trigger).some(node => node.svg));
  const unpin = find(frame, node => node.label?.startsWith('从侧边栏取消固定'));
  assert(unpin);
  assert.equal(nodes(frame.tree).filter(node => node.label?.startsWith('从侧边栏取消固定')).length, 1);
  const schedules = find(frame, node => node.tag === 'button' && node.label && unpin.label.endsWith(node.label));
  assert(schedules);
  event(unpin, 'click');
  await next(frame => frame.kind === 'focus' && frame.id === trigger.id);
  await next(frame => more(frame) && !byLabel(frame, schedules.label));

  event(trigger, 'key', { key: 'ArrowDown' });
  frame = await next(frame => menu(frame));
  assert.equal(menu(frame).style.width, 288);
  assert.equal(menu(frame).anchoredMenu, true);
  assert(find(frame, node => node.style?.anchorName === menu(frame).style.positionAnchor));
  assert(action(frame, schedules.label));
  assert(action(frame, '浏览更多插件'));
  const create = action(frame, '创建你的插件');
  assert(create);
  assert.equal(create.style.alignItems, 'center');
  const pin = nodes(menu(frame)).find(node => node.label?.includes(schedules.label));
  assert(pin);
  event(create, 'key', { key: 'Escape', composing: true });
  event(create, 'key', { key: 'Escape' });
  await dismiss(trigger.id);

  event(trigger, 'click');
  frame = await next(frame => menu(frame));
  event(action(frame, '浏览更多插件'), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'selectSidebarPanel', id: 'plugins',
  });
  await next(frame => more(frame) && !menu(frame));

  event(trigger, 'click');
  frame = await next(frame => menu(frame));
  event(action(frame, '创建你的插件'), 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'startSidebarDraft', session: 'root', preset: 'cordis',
    prompt: '创建一个带左侧栏入口的 DSH 插件。', append: true,
  });
  await next(frame => more(frame) && !menu(frame));

  event(trigger, 'click');
  frame = await next(frame => menu(frame));
  event(nodes(menu(frame)).find(node => node.label === pin.label), 'click');
  await next(frame => more(frame) && !menu(frame) && byLabel(frame, schedules.label));
  event(trigger, 'click');
  await next(frame => menu(frame));
  update('other', { plugins: false });
  await next(frame => more(frame) && !menu(frame));
  event(trigger, 'click');
  frame = await next(frame => menu(frame));
  assert.equal(action(frame, '浏览更多插件'), undefined);
  send({ kind: 'outside' });
  await next(frame => more(frame) && !menu(frame));
  event(trigger, 'click');
  await next(frame => menu(frame));
  update('other', { collapsed: true });
  await next(frame => frame.kind === 'frame' && !more(frame) && !menu(frame));
  await close();
});

test('locked sidebar settings launcher delegates opening to the native window', { timeout: 12000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  const show = (enabled, open, kind = 'update') => send({ kind, snapshot: {
    ...snapshot, sidebarSettings: { enabled, open },
  } });
  const settings = frame => find(frame, node => node.seat === 'sidebar.settings');
  const launcher = frame => nodes(settings(frame)).find(node => node.tag === 'button' && node.label === '设置');
  const expectOpen = async () => assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'openDesktopSettings',
  });
  show(true, false, 'show');
  const button = launcher(await next(frame => launcher(frame)));
  assert.equal(button.title, '设置');
  assert.equal(typeof button.style.height, 'number');
  assert.equal(button.style.flexDirection, 'row');
  const icon = nodes(button).find(node => node.svg);
  assert(icon);
  assert(nodes(button).some(node => node.text === '设置'));
  event(button, 'key', { key: 'Enter', composing: true });
  event(button, 'key', { key: 'Enter' });
  await expectOpen();
  show(true, true);
  const shown = launcher(await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return launcher(frame) && !launcher(frame).title;
  }));
  event(shown, 'click');
  show(false, false);
  const disabled = launcher(await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return launcher(frame)?.disabled;
  }));
  event(disabled, 'click');
  event(disabled, 'key', { key: 'Enter' });
  show(true, false);
  const ready = launcher(await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return launcher(frame) && !launcher(frame).disabled;
  }));
  event(ready, 'click');
  await expectOpen();
  await close();
});

test('locked conversation header updates the title and only renames the selected editable session', { timeout: 12000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const seat = 'conversation.session.header.title';
  const first = { session: 'first', title: '已有会话标题🙂', rename: true };
  const second = { session: 'second', title: '另一个会话', rename: false };
  const show = (sessionTitle, kind = 'update') => send({
    kind, snapshot: workspaceSnapshot({ selected: sessionTitle?.session, sessionTitle }),
  });
  const header = frame => find(frame, node => node.seat === seat);
  const text = (root, title) => root && nodes(root).find(node => node.text === title);
  const rename = root => nodes(root).find(node => node.pointerEvents?.includes('doubleClick'));
  const noAction = predicate => next(frame => {
    assert.notEqual(frame.kind, 'action');
    return predicate(frame);
  });

  show(first, 'show');
  const initial = header(await next(frame => text(header(frame), first.title)));
  const crumb = nodes(initial).find(node => node.tag === 'span' && node.children.some(child => child.text === first.title));
  assert(crumb.style.noWrap);
  assert(crumb.style.clip);
  assert.equal(crumb.style.maxWidth, 220);
  // The locked conversation stylesheet uses symmetric 4px 8px padding.
  assert.deepEqual(crumb.style.padding, [4, 8]);
  assert(nodes(initial).some(node => node.tag === 'nav' && node.label === '会话层级'));
  assert(rename(initial));
  event(rename(initial), 'click');
  const updated = { ...first, title: '保存后的标题' };
  show(updated);
  const refreshed = await noAction(frame => text(header(frame), updated.title));
  const oldTitle = rename(header(refreshed));
  event(oldTitle, 'doubleClick');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'sessionHeaderAction', session: first.session, action: 'rename',
  });

  show(second);
  const changed = await next(frame => text(header(frame), second.title));
  assert(!rename(header(changed)));
  event(oldTitle, 'doubleClick');
  show(null);
  await noAction(frame => frame.kind === 'frame' && !find(frame, node => node.seat === seat));
  await close();
});

test('locked session header menu keeps original export actions and isolates the active session', { timeout: 14000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  const available = { archived: false, pinned: false, rename: true, fork: false, pin: true, archive: true,
    plugins: true, export: true, feedback: true };
  const show = (session, more = available, kind = 'update') => send({ kind, snapshot: {
    ...snapshot, selected: session, sessionHeaderMenu: more && { ...more, session },
  } });
  const trigger = frame => find(frame, node => node.seat === 'conversation.session.header.more');
  const popup = frame => find(frame, node => node.anchoredMenu && node.style.positionAnchor === 'session-header-more');
  const row = (frame, label) => nodes(popup(frame)).find(node => node.domRole === 'menuitem'
    && nodes(node).some(part => part.text === label));
  const copy = '复制会话为 Markdown';
  const open = async (origin, input = 'click') => {
    event(origin, input, input === 'key' ? { key: 'Enter' } : {});
    return next(frame => row(frame, copy));
  };

  show('first', available, 'show');
  const first = trigger(await next(frame => trigger(frame)));
  assert.equal(first.label, '更多操作');
  assert.equal(first.title, '更多操作');
  assert.deepEqual([first.style.width, first.style.height], [28, 28]);
  let frame = await open(first, 'key');
  assert(!trigger(frame).title);
  assert.equal(popup(frame).domRole, 'menu');
  assert.equal(popup(frame).style.scroll, true);
  assert(row(frame, '重命名'));
  assert(row(frame, '分叉会话').disabled);
  assert(row(frame, '置顶会话'));
  assert(row(frame, '归档会话'));
  assert(row(frame, '会话插件'));
  assert(row(frame, '反馈'));
  assert(nodes(row(frame, '下载 Session 日志')).some(node => node.svg));
  const oldDownload = row(frame, '下载 Session 日志');

  show('first', { ...available, pinned: true, export: false });
  frame = await next(frame => row(frame, '取消置顶') && row(frame, copy)?.disabled);
  event(row(frame, copy), 'click');
  event(row(frame, '取消置顶'), 'key', { key: 'Escape', composing: true });
  event(row(frame, '取消置顶'), 'key', { key: 'Escape' });
  let restored = false;
  let dismissed = false;
  frame = await next(frame => {
    assert.notEqual(frame.kind, 'action');
    if (frame.kind === 'focus' && frame.id === first.id) restored = true;
    if (frame.kind === 'frame' && trigger(frame) && !popup(frame)) dismissed = true;
    return restored && dismissed;
  });

  show('first');
  frame = await open(first);
  show('second', { ...available, feedback: false });
  frame = await next(frame => trigger(frame)?.id !== first.id && trigger(frame) && !popup(frame));
  const second = trigger(frame);
  event(oldDownload, 'click');
  frame = await open(second);
  assert(!row(frame, '反馈'));
  event(row(frame, '下载 Session 日志'), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'sessionHeaderAction', session: 'second', action: 'downloadLog',
  });
  await next(frame => frame.kind === 'frame' && trigger(frame) && !popup(frame));
  frame = await open(second);
  event(row(frame, copy), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'sessionHeaderAction', session: 'second', action: 'copyMarkdown',
  });
  await next(frame => frame.kind === 'frame' && trigger(frame) && !popup(frame));
  frame = await open(second);
  event(row(frame, '归档会话'), 'key', { key: 'Tab' });
  await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return frame.kind === 'frame' && trigger(frame) && !popup(frame);
  });
  await open(second);
  send({ kind: 'outside' });
  await next(frame => frame.kind === 'frame' && trigger(frame) && !popup(frame));
  show('second', null);
  await next(frame => frame.kind === 'frame' && !trigger(frame));
  await close();
});

test('locked right-sidebar corner follows the native pane and dispatches only for its own session', { timeout: 12000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  const show = (session, sidebar, kind = 'update') => send({ kind, snapshot: {
    ...snapshot, selected: session, sidebarCorner: sidebar && { session, ...sidebar },
  } });
  const corner = frame => find(frame, node => node.seat === 'conversation.session.header.corner');
  const enabled = { enabled: true, expanded: false };
  show('first', enabled, 'show');
  const trigger = corner(await next(frame => corner(frame)));
  assert.equal(trigger.label, '打开右侧边栏');
  assert.equal(trigger.title, '打开侧边栏');
  assert.deepEqual([trigger.style.width, trigger.style.height], [28, 28]);
  const glyph = nodes(trigger).find(node => node.svg);
  assert.match(glyph.svg, /translate\(16 0\) scale\(-1 1\)/);
  assert.deepEqual([glyph.style.width, glyph.style.height], [15, 15]);
  event(trigger, 'key', { key: 'Enter', composing: true });
  event(trigger, 'key', { key: 'Enter' });
  assert.deepEqual(await next(frame => frame.kind === 'action'),
    { kind: 'action', serial: 1, operation: 'expandSidebar', session: 'first' });
  show('first', { ...enabled, expanded: true });
  await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return frame.kind === 'frame' && !corner(frame);
  });
  event(trigger, 'click');
  show('second', { ...enabled, enabled: false });
  const disabled = corner(await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return corner(frame)?.disabled;
  }));
  event(disabled, 'click');
  event(disabled, 'key', { key: 'Enter' });
  show('second', enabled);
  const current = corner(await next(frame => {
    assert.notEqual(frame.kind, 'action');
    return corner(frame) && !corner(frame).disabled;
  }));
  assert.notEqual(current.id, trigger.id);
  event(trigger, 'key', { key: 'Enter' });
  event(current, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'),
    { kind: 'action', serial: 1, operation: 'expandSidebar', session: 'second' });
  show('second', null);
  await next(frame => frame.kind === 'frame' && !corner(frame));
  await close();
});

test('locked conversation shows the welcome area and picks a workspace through the native directory flow', { timeout: 15000 }, async t => {
  const { close, send, find, next, event, reply } = startWorkspaceWorker(t);
  const items = [{ workspaceId: 'alpha', title: 'Workspace Alpha', path: 'C:/alpha', sessionIds: ['a'] },
    { workspaceId: 'beta', title: 'Workspace Beta', path: 'C:/beta', sessionIds: ['b'] }];
  const snapshot = {
    canNavigate: true, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items, pinnedSessionIds: [], archivedSessionIds: [] },
  };
  const refresh = (session, enabled, kind = 'update') => send({ kind, snapshot: {
    ...snapshot, selected: session, emptyHero: session === 'a', composerWorkspace: { session, enabled },
  } });
  const seat = frame => find(frame, node => node.seat === 'conversation.hero.workspace');
  const welcome = frame => find(frame, node => node.seat === 'conversation.hero.welcome');
  const chip = frame => nodes(seat(frame)).find(node => node.style.anchorName === 'composer-workspace-picker');
  const menu = frame => nodes(seat(frame)).find(node => node.portal && node.style.positionAnchor === 'composer-workspace-picker');
  const row = (frame, label) => nodes(menu(frame)).find(node => node.domRole === 'menuitemradio'
    && nodes(node).some(child => child.text === label));
  const chipShows = (frame, label) => nodes(chip(frame)).some(node => node.text === label);
  const open = async frame => {
    event(chip(frame), 'key', { key: 'Enter' });
    return next(frame => menu(frame));
  };
  refresh('a', true, 'show');
  let frame = await open(await next(frame => chipShows(frame, 'Workspace Alpha')));
  const headline = nodes(welcome(frame)).find(node => node.style.fontSize === 26);
  assert(headline);
  assert.equal(headline.style.alignItems, 'center');
  const title = nodes(headline).find(node => node.children.some(child => child.text === '探索未至之境'));
  assert(title);
  assert(nodes(headline).some(node => node.text === '预览版'));
  assert(nodes(headline).some(node => node.svg?.includes('viewBox=')));
  const alpha = row(frame, 'Workspace Alpha');
  const beta = row(frame, 'Workspace Beta');
  assert(alpha.selected);
  assert(!beta.selected);
  assert(nodes(chip(frame)).filter(node => node.tag === 'svg').length >= 2);
  event(alpha, 'key', { key: 'ArrowDown' });
  await next(frame => frame.kind === 'focus' && frame.id === beta.id);
  event(beta, 'key', { key: 'Enter' });
  const selected = await next(frame => frame.kind === 'action');
  assert.equal(selected.operation, 'selectComposerWorkspace');
  assert.equal(selected.session, 'a');
  assert.equal(selected.id, 'beta');
  reply(selected, {});

  const previousChip = chip(frame).id;
  refresh('b', true);
  frame = await open(await next(frame => chipShows(frame, 'Workspace Beta') && chip(frame).id !== previousChip && !menu(frame)));
  assert.equal(welcome(frame), undefined);
  assert(row(frame, 'Workspace Beta').selected);
  event(row(frame, 'Workspace Beta'), 'key', { key: 'Escape' });
  frame = await open(await next(frame => chipShows(frame, 'Workspace Beta') && !menu(frame)));
  const add = frame => row(frame, '添加工作区…');
  event(add(frame), 'click');
  const cancelled = await next(frame => frame.operation === 'pickComposerDirectory');
  assert.equal(cancelled.session, 'b');
  refresh('b', false);
  await next(frame => chip(frame)?.disabled && !menu(frame));
  reply(cancelled, { path: null });
  refresh('b', true);
  frame = await open(await next(frame => chip(frame)?.disabled === false && !menu(frame)));
  event(add(frame), 'click');
  const picked = await next(frame => frame.operation === 'pickComposerDirectory');
  assert.notEqual(picked.request, cancelled.request);
  reply(picked, { path: 'C:/picked' });
  const adopted = await next(frame => frame.kind === 'action');
  assert.equal(adopted.operation, 'selectComposerWorkspace');
  assert.equal(adopted.session, 'b');
  assert.equal(adopted.id, 'C:/picked');
  reply(adopted, {});

  frame = await open(await next(frame => chip(frame) && !menu(frame)));
  event(add(frame), 'click');
  const stale = await next(frame => frame.operation === 'pickComposerDirectory');
  const oldChip = chip(frame).id;
  refresh('a', true);
  frame = await next(frame => {
    assert.notEqual(frame.operation, 'selectComposerWorkspace');
    return chipShows(frame, 'Workspace Alpha') && chip(frame).id !== oldChip;
  });
  assert(welcome(frame));
  reply(stale, { path: 'C:/stale' });
  event(chip(frame), 'key', { key: 'Enter' });
  await next(frame => {
    assert.notEqual(frame.operation, 'selectComposerWorkspace');
    return row(frame, 'Workspace Alpha')?.selected;
  });
  await close();
});

test('the original welcome fish emits its motion only while hovering with animation enabled', { timeout: 10000 }, async t => {
  const { send, next, find, event, close } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, selected: null, expanded: {}, archivedFilter: 'default', statuses: [],
    emptyHero: true, composerWorkspace: { session: null, enabled: true },
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  const hero = frame => find(frame, node => node.seat === 'conversation.hero.welcome');
  const fish = frame => nodes(hero(frame)).find(node => node.svg);
  const hitbox = frame => nodes(hero(frame)).find(node => node.pointerEvents?.includes('pointerEnter')
    && node.children.some(child => child.id === fish(frame)?.id));
  const swimming = frame => fish(frame)?.svg.includes('<animate ');
  send({ kind: 'show', snapshot });
  let frame = await next(frame => hitbox(frame));
  assert(!swimming(frame));
  event(hitbox(frame), 'pointerEnter', { reducedMotion: true });
  send({ kind: 'update', snapshot: { ...snapshot, composerWorkspace: { session: null, enabled: false } } });
  frame = await next(frame => {
    assert(!swimming(frame));
    return hitbox(frame) && find(frame, node => node.style?.anchorName === 'composer-workspace-picker' && node.disabled);
  });
  event(hitbox(frame), 'pointerEnter', { reducedMotion: false });
  frame = await next(swimming);
  assert.match(fish(frame).svg, /keyTimes="0;0\.35;0\.55;0\.75;1"/);
  assert.match(fish(frame).svg, /dur="1\.6s"/);
  assert.deepEqual(fish(frame).style.svgSway.frames, [
    { at: 0, angle: 0, x: 0, y: 0 }, { at: 0.35, angle: -4, x: -0.4, y: -0.9 },
    { at: 0.7, angle: 1.6, x: 0.3, y: 0.2 }, { at: 1, angle: 0, x: 0, y: 0 },
  ]);
  assert.equal(fish(frame).style.svgSway.originY, 0.6);
  event(hitbox(frame), 'pointerLeave');
  frame = await next(frame => fish(frame) && !swimming(frame));
  event(hitbox(frame), 'pointerEnter', { reducedMotion: false });
  await next(swimming);
  send({ kind: 'update', snapshot: { ...snapshot, emptyHero: false } });
  await next(frame => frame.kind === 'frame' && !hero(frame));
  await close();
});

test('locked Workspace archive notice supplies undo, filter and automatic dismissal', { timeout: 15000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, selected: null, expanded: {}, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: [], byId: {}, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [], pinnedSessionIds: [], archivedSessionIds: ['a'] },
  };
  const refresh = (archiveNotice, archivedFilter = 'default', kind = 'update') =>
    send({ kind, snapshot: { ...snapshot, archivedFilter, archiveNotice } });
  const first = { sessionId: 'a', seq: 20, kind: 'archived' };
  const toast = frame => find(frame, node => node.portal && node.domRole === 'alert');
  const action = (node, label) => nodes(node).find(item => item.tag === 'button' && nodes(item).some(child => child.text === label));
  refresh(first, 'default', 'show');
  let frame = await next(frame => Boolean(toast(frame)));
  assert(nodes(toast(frame)).some(node => node.text === '会话已归档，可'));
  assert(action(toast(frame), '筛选已归档会话'));
  const undoButton = action(toast(frame), '撤销');
  assert.deepEqual(undoButton.style.padding, [0, 3]);
  assert.equal(undoButton.style.color, 0x7aaaffff);
  event(undoButton, 'click');
  const undo = await next(frame => frame.kind === 'action');
  assert.deepEqual(undo, { kind: 'action', serial: 1, operation: 'undoArchiveNotice', id: 'a', seq: 20 });

  refresh({ ...first, seq: 21, kind: 'stoppedAndArchived' });
  frame = await next(frame => nodes(toast(frame)).some(node => node.text === '已停止并归档，可'));
  event(action(toast(frame), '筛选已归档会话'), 'click');
  const filter = await next(frame => frame.kind === 'action');
  assert.deepEqual(filter, { kind: 'action', serial: 1, operation: 'showArchivedFromNotice', id: 'a', seq: 21 });

  refresh({ ...first, seq: 22, message: '归档后续操作需要检查', tone: 'warning' }, 'show');
  frame = await next(frame => nodes(toast(frame)).some(node => node.text === '归档后续操作需要检查'));
  assert(action(toast(frame), '撤销'));
  assert(!action(toast(frame), '筛选已归档会话'));
  const expired = await next(frame => frame.kind === 'action');
  assert.deepEqual(expired, { kind: 'action', serial: 1, operation: 'dismissArchiveNotice', id: 'a', seq: 22 });
  refresh(null, 'show');
  await next(frame => frame.kind === 'frame' && !toast(frame));
  await close();
});

test('locked Workspace dialogs submit and settle the selected session operation', { timeout: 12000 }, async t => {
  const { close, send, find, next, event } = startWorkspaceWorker(t);
  const snapshot = {
    canNavigate: true, selected: 'a', expanded: { root: true }, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: ['a'], byId: { a: { id: 'a', title: '旧标题', cwd: 'C:/workspace',
      blank: false, updatedAt: 1, retainedBy: { mainView: 1 } } }, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', pinnedSessionIds: [], archivedSessionIds: [], items: [{
      workspaceId: 'root', title: '工作区', path: 'C:/workspace', sessionIds: ['a'], createdAt: '2026-12-01T00:00:00.000Z',
    }] },
  };
  const show = (dialog, kind = 'update') => send({ kind, snapshot: { ...snapshot, dialog } });
  const rename = { kind: 'rename', sessionId: 'a', ticket: 1, currentTitle: '旧标题' };
  show(rename, 'show');
  const opening = await next(frame => find(frame, node => node.nativeSlot === 'session-rename'));
  const field = find(opening, node => node.nativeSlot === 'session-rename');
  assert(field.input.autoFocus);
  assert.equal(field.input.value, '旧标题');
  assert(find(opening, node => node.text === '取消'));
  event(field, 'change', { value: '  新会话标题  ' });
  await next(frame => find(frame, node => node.input?.value === '  新会话标题  '));
  event(field, 'key', { key: 'Enter' });
  const save = await next(frame => frame.operation === 'submitRename');
  assert.deepEqual(save, { kind: 'action', serial: 1, operation: 'submitRename', id: 'a', ticket: 1,
    request: 1, title: '新会话标题' });
  send({ kind: 'dialogResult', request: save.request, error: '会话正在保存，请重试。' });
  await next(frame => find(frame, node => node.domRole === 'alert' && nodes(node).some(child => child.text === '会话正在保存，请重试。')));
  event(field, 'key', { key: 'Enter' });
  const retry = await next(frame => frame.operation === 'submitRename');
  assert.equal(retry.title, '新会话标题');
  send({ kind: 'dialogResult', request: retry.request });
  assert.equal((await next(frame => frame.operation === 'dismissDialog')).ticket, 1);

  const archive = { kind: 'archive', sessionId: 'a', ticket: 2, displayTitle: retry.title,
    activity: [{ kind: 'turn' }, { kind: 'schedule', items: [{ id: 'job-1', label: '待执行自动化' }] }] };
  show(archive);
  const archiveForm = await next(frame => find(frame, node => node.domRole === 'dialog' && node.label?.includes('归档')));
  assert(find(archiveForm, node => node.text?.includes('待执行自动化')));
  const confirm = find(archiveForm, node => node.tag === 'button' && nodes(node).some(child => child.text === '停止并归档'));
  assert(confirm);
  event(confirm, 'click');
  const requested = await next(frame => frame.operation === 'confirmArchive');
  assert.equal(requested.ticket, archive.ticket);
  assert.equal(requested.id, archive.sessionId);
  send({ kind: 'dialogResult', request: requested.request });
  assert.equal((await next(frame => frame.operation === 'dismissDialog')).ticket, 2);
  await close();
});

test('locked Workspace browser owns the tree, session actions and search', { timeout: 12000 }, async t => {
  const { close, send, find, next, event, locate, reply } = startWorkspaceWorker(t);
  const byId = Object.fromEntries(['a', 'b'].map((id, index) => [id, {
    id, title: 'Session ' + id.toUpperCase(), retainedBy: { mainView: id === 'a' ? 1 : 0 },
    cwd: 'C:/workspace', updatedAt: Date.now() - index * 120_000, blank: false,
  }]));
  const snapshot = {
    canNavigate: true, selected: 'a', expanded: { root: true }, archivedFilter: 'default',
    appOpen: { enabled: true, apps: ['explorer', 'vscode'], icons: ['explorer'], preferred: 'explorer' },
    statuses: [['a', { pendingInteraction: { kind: 'question' } }]],
    sessions: { phase: 'ready', byId, ids: ['a', 'b'], projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [{
      workspaceId: 'root', title: 'Workspace Alpha', path: 'C:/workspace',
      sessionIds: ['a', 'b'], createdAt: '2026-12-01T00:00:00.000Z',
    }], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  send({ kind: 'show', snapshot });
  const buttonWith = (frame, text) => find(frame, n => n.domRole === 'treeitem'
    && nodes(n).some(child => child.text === text));
  const ready = await next(frame => Boolean(buttonWith(frame, 'Session B')));
  const list = nodes(ready.tree).find(node => node.style?.scroll && nodes(node).some(n => n.text === 'Session B'));
  assert(list);
  for (const child of list.children) {
    assert.equal(child.style.flexNone, true);
    assert.equal(child.style.flexGrow, false);
  }
  const workspaceRow = buttonWith(ready, 'Workspace Alpha');
  assert.equal(workspaceRow.style.gap, 6);
  assert.equal(buttonWith(ready, 'Session B').children.find(child => child.style.flexGrow).style.margin[3],
    workspaceRow.style.gap);
  assert(nodes(buttonWith(ready, 'Session B')).some(node => node.text === '2分钟'));
  const selected = buttonWith(ready, 'Session A');
  const rowB = buttonWith(ready, 'Session B');
  assert.equal(rowB.style.hoverDisplaySource, true);
  assert(!rowB.pointerEvents?.includes('pointerEnter'));
  assert(!rowB.pointerEvents?.includes('pointerLeave'));
  const actionB = nodes(rowB).find(node => node.label === '会话“Session B”的操作');
  assert.ok(actionB);
  const actions = nodes(rowB).find(node => node.children.includes(actionB));
  assert.deepEqual(actions.style.hoverDisplay, { source: rowB.id, showWhenHovered: true });
  assert.equal(actions.style.flexDirection, 'row');
  assert.deepEqual(actions.children.map(child => child.label), ['会话“Session B”的操作', '归档会话', '置顶会话']);
  const resting = nodes(rowB).find(node => node.style?.hoverDisplay?.source === rowB.id
    && node.style.hoverDisplay.showWhenHovered === false);
  assert.ok(resting);
  assert(nodes(resting).some(node => node.text === '2分钟'));
  assert(selected.pointerEvents.includes('contextMenu'));
  event(selected, 'contextMenu');
  const pin = await locate(n => n.domRole === 'menuitemradio' && nodes(n).some(child => child.text === '置顶会话'));
  event(pin, 'click');
  assert.equal((await next(frame => frame.kind === 'action')).operation, 'pin');
  event(selected, 'contextMenu');
  const rename = await locate(n => n.domRole === 'menuitemradio' && nodes(n).some(child => child.text === '重命名'));
  event(rename, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'rename', id: 'a',
  });
  const title = nodes(selected).find(node => node.pointerEvents?.includes('doubleClick'));
  assert(title);
  event(title, 'mouseDown', { detail: 1 });
  event(title, 'doubleClick', { detail: 2 });
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'rename', id: 'a',
  });
  const primary = find(ready, n => n.label === '用 文件资源管理器 打开');
  assert(primary);
  assert(nodes(primary).some(node => node.image?.source === 'dshr-open-in-app:explorer'));
  event(primary, 'click');
  const launch = await next(frame => frame.kind === 'action');
  assert.deepEqual(launch, {
    kind: 'action', serial: 1, operation: 'launchApp', request: 1, app: 'explorer', path: 'C:/workspace',
  });
  reply(launch, { ok: true });
  event(selected, 'contextMenu');
  const openWith = await locate(n => n.domRole === 'menuitemradio' && nodes(n).some(child => child.text === '在应用中打开'));
  event(openWith, 'click');
  const code = await locate(n => n.domRole === 'menuitemradio' && nodes(n).some(child => child.text === 'VS Code'));
  event(code, 'click');
  const alternative = await next(frame => frame.kind === 'action');
  assert.deepEqual(alternative, {
    kind: 'action', serial: 1, operation: 'launchApp', request: 2, app: 'vscode', path: 'C:/workspace',
  });
  reply(alternative, { ok: true });
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'rememberApp', app: 'vscode',
  });
  event(buttonWith(ready, 'Session B'), 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'openSession', id: 'b',
  });
  send({ kind: 'openSearch' });
  const input = await locate(n => n.input);
  event(input, 'change', { value: 'superseded content' });
  const superseded = await next(frame => frame.kind === 'search');
  event(input, 'change', { value: 'unique content' });
  let cancelled;
  const query = await next(frame => {
    if (frame.kind === 'cancel') cancelled = frame.request;
    return frame.kind === 'search';
  });
  assert.equal(cancelled, superseded.request);
  assert.equal(query.query, 'unique content');
  reply(superseded, { ok: true, items: [{ sessionId: 'a', snippet: 'stale search' }], hasMore: false });
  reply(query, { ok: true,
    items: [{ sessionId: 'b', snippet: 'unique content in historical message' }], hasMore: false });
  const result = await next(frame => find(frame, n => n.text === 'unique content in historical message'));
  assert(!find(result, n => n.text === 'stale search'));
  event(buttonWith(result, 'Session B'), 'click');
  assert.equal((await next(frame => frame.kind === 'action')).id, 'b');
  const filters = await locate(n => n.label === '视图选项');
  event(filters, 'click');
  const only = await locate(n => n.domRole === 'menuitemradio' && nodes(n).some(child => child.text === '仅显示已归档'));
  event(only, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action'), {
    kind: 'action', serial: 1, operation: 'filter', filter: 'only',
  });
  await close();
});

test('locked Workspace browser moves whole groups and orders sessions with its original restrictions',
  { timeout: 12000 }, async t => {
    const { close, send, find, next } = startWorkspaceWorker(t);
    const extra = Array.from({ length: 18 }, (_, index) => `extra-${index}`);
    const ids = ['a', 'b', 'x', 'p', 'c', ...extra];
    const byId = Object.fromEntries(ids.map((id, index) => [id, { id, title: `Session ${id}`,
      retainedBy: { mainView: id === 'a' ? 1 : 0 }, cwd: id === 'c' || id.startsWith('extra-') ? 'C:/beta' : 'C:/alpha',
      updatedAt: Date.now() - index * 120_000, blank: false, archived: id === 'x' }]));
    const items = [
      { workspaceId: 'alpha', title: 'Workspace Alpha', path: 'C:/alpha', sessionIds: ['a', 'b', 'x', 'p'] },
      { workspaceId: 'beta', title: 'Workspace Beta', path: 'C:/beta', sessionIds: ['c', ...extra] },
    ];
    const snapshot = { canNavigate: true, selected: 'a', expanded: { alpha: true, beta: true }, archivedFilter: 'show',
      statuses: [], workspaceView: { groupBy: 'workspace', orderBy: 'updated', sessionOrderByAccount: {} },
      sessions: { phase: 'ready', byId, ids, projectionsBySession: {} },
      workspaces: { phase: 'ready', state: 'ready', items, pinnedSessionIds: ['p'], archivedSessionIds: ['x'] } };
    const row = (frame, text, kind = 'session') => find(frame, node => node.rowDrag?.kind === kind
      && nodes(node).some(child => child.text === text));
    const drag = (phase, node, clientY = 105) => send({ kind: 'sidebarDrag', phase, id: node.id, clientY,
      bounds: [{ id: node.id, top: 100, left: 0, width: 250, height: 30 }] });

    send({ kind: 'show', snapshot });
    let tree = await next(frame => row(frame, 'Session c'));
    assert(find(tree, node => node.text?.includes('展开其余')));
    assert(!find(tree, node => node.rowDrag?.kind === 'overflow'));
    const a = row(tree, 'Session a');
    const b = row(tree, 'Session b');
    const c = row(tree, 'Session c');
    const pinned = row(tree, 'Session p');
    assert.equal(row(tree, 'Session x').rowDrag.source, false);
    drag('dragStart', a);
    drag('dragOver', c);
    drag('dragOver', pinned);
    drag('dragOver', b, 125);
    tree = await next(frame => find(frame, node => node.rowDrag?.marker));
    assert.equal(row(tree, 'Session b').rowDrag.marker, 'after');
    drag('drop', b, 125);
    drag('dragEnd', a);
    const saved = await next(frame => frame.operation === 'saveView');
    assert.equal(saved.view.orderBy, 'manual');
    assert.deepEqual(saved.view.sessionOrderByAccount.alpha, ['b', 'a', 'x', 'p']);
    assert.deepEqual(saved.view.sessionOrderByAccount.beta, ['c', ...extra]);
    send({ kind: 'workspaceViewResult', request: saved.request, view: saved.view });
    tree = await next(frame => Boolean(row(frame, 'Session b')) && !find(frame, node => node.rowDrag?.marker));

    const beta = row(tree, 'Workspace Beta', 'workspace');
    drag('dragStart', beta);
    tree = await next(frame => find(frame, node => node.rowDrag?.kind === 'group' && node.rowDrag.target));
    const alphaGroup = row(tree, 'Workspace Alpha', 'group');
    drag('dragOver', alphaGroup);
    tree = await next(frame => row(frame, 'Workspace Alpha', 'group')?.rowDrag.marker === 'before');
    drag('drop', row(tree, 'Workspace Alpha', 'group'));
    drag('dragEnd', beta);
    assert.deepEqual(await next(frame => frame.kind === 'action'), {
      kind: 'action', serial: 1, operation: 'insertWorkspace', id: 'beta', before: 'alpha',
    });

    await close();
    const reopened = startWorkspaceWorker(t);
    reopened.send({ kind: 'show', snapshot: { ...snapshot, workspaceView: saved.view,
      workspaces: { ...snapshot.workspaces, items: [items[1], items[0]] } } });
    tree = await reopened.next(frame => row(frame, 'Session b'));
    const layout = nodes(tree.tree);
    assert(layout.indexOf(row(tree, 'Workspace Beta', 'workspace')) < layout.indexOf(row(tree, 'Workspace Alpha', 'workspace')));
    assert(layout.indexOf(row(tree, 'Session b')) < layout.indexOf(row(tree, 'Session a')));
    assert(layout.indexOf(row(tree, 'Session p')) < layout.indexOf(row(tree, 'Session b')));
    const reopenedB = row(tree, 'Session b');
    const reopenedA = row(tree, 'Session a');
    reopened.send({ kind: 'sidebarDrag', phase: 'dragStart', id: reopenedA.id });
    reopened.send({ kind: 'sidebarDrag', phase: 'dragOver', id: reopenedB.id, clientY: 102,
      bounds: [{ id: reopenedB.id, top: 100, height: 30 }] });
    await reopened.next(frame => row(frame, 'Session b')?.rowDrag.marker === 'before');
    reopened.send({ kind: 'cancelSidebarDrag' });
    const cancelled = await reopened.next(frame => row(frame, 'Session b') && !find(frame, node => node.rowDrag?.marker));
    assert(nodes(cancelled.tree).indexOf(row(cancelled, 'Session b')) < nodes(cancelled.tree).indexOf(row(cancelled, 'Session a')));
    await reopened.close();
  });

test('locked main slot searches, opens the schedule editor, and scopes task tab updates', { timeout: 15000 }, async t => {
  const { send, next, reply, event, find, close } = startWorkspaceWorker(t);
  const page = f => find(f, node => node.seat === 'workspace.main');
  const fields = f => nodes(page(f)).filter(n => n.input);
  const button = (f, name) => nodes(page(f)).find(n => n.tag === 'button'
    && (n.label === name || nodes(n).some(m => m.text === name)));
  const task = { id: 'schedule-fixture', status: 'active', title: 'Task alpha', prompt: 'Read tomorrow', kind: 'after',
    afterSeconds: 60, scheduledAt: '2099-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
    target: { kind: 'session', sessionId: 'a' }, involvedSessionIds: ['a'] };
  const snapshot = (main, task) => workspaceSnapshot({ schedule: { revision: 1, main, task } });
  send({ kind: 'show', snapshot: snapshot(1) });
  reply(await next(f => f.operation === 'readScheduleCatalog'), { ok: true, value: [task] });
  let f = await next(f => button(f, task.title));
  event(fields(f)[0], 'change', { value: 'absent task' });
  f = await next(f => fields(f)[0]?.input.value === 'absent task' && !button(f, task.title));
  event(fields(f)[0], 'change', { value: '' });
  f = await next(f => button(f, task.title));
  event(button(f, '选择创建方式'), 'click');
  f = await next(f => button(f, '手动创建'));
  event(button(f, '手动创建'), 'click');
  f = await next(f => fields(f).some(n => n.input.multiline));
  assert(button(f, '关闭创建页'));
  const selected = { ...task, id: 'selected-task', title: 'Task beta' };
  send({ kind: 'update', snapshot: snapshot(2, { id: selected.id, sessionId: 'a' }) });
  // The tab first renders the previous catalog before its own subscription mounts.
  reply(await next(f => f.operation === 'readScheduleCatalog'), { ok: true, value: [selected] });
  f = await next(f => fields(f)[0]?.input.value === selected.title && button(f, '暂停任务') && !button(f, '暂停任务').disabled);
  assert.equal(fields(f).length, 2);
  event(button(f, '暂停任务'), 'click');
  const edit = await next(f => {
    if (f.operation === 'readScheduleCatalog') reply(f, { ok: true, value: [selected] });
    return f.operation === 'panelRequest' && f.method === 'edit';
  });
  assert.equal(edit.generation, 2);
  assert.equal(edit.service, 'schedule');
  assert.deepEqual(edit.input, { id: selected.id, action: 'update', patch: { active: false }, expectedUpdatedAt: selected.updatedAt });
  send({ kind: 'update', snapshot: snapshot(null) });
  await next(f => f.kind === 'frame' && !page(f));
  reply(edit, { ok: false });
  await close();
});

test('main slot binds plugin edits to the open inventory and retires stale replies', { timeout: 12000 }, async t => {
  const { send, next, reply, event, find, close } = startWorkspaceWorker(t);
  const snapshot = manager => workspaceSnapshot({ manager });
  const panel = frame => find(frame, node => node.seat === 'workspace.main');
  const toggle = frame => nodes(panel(frame)).find(node => node.label === '启用 测试包');
  const inventory = frame => frame.operation === 'panelRequest' && frame.method === 'inventory';
  const name = '@deepseek-ai/dsh-experimental-inspector-profile';
  const result = enabled => ({ ok: true, value: { capabilities: { managementAvailable: true }, plugins: [],
    bundles: [{ name, enabled, official: true, availability: 'installation', optional: true,
      version: '0.4.0-rc.2', rows: [], meta: { title: { zh: '测试包' } } }] } });
  send({ kind: 'show', snapshot: snapshot(41) });
  const first = await next(inventory);
  assert.equal(first.generation, 41);
  assert.equal(first.service, 'pluginManager');
  reply(first, result(false));
  const button = (frame, label) => nodes(panel(frame)).find(node => node.label === label);
  const details = frame => frame.operation === 'panelRequest' && frame.method === 'readBundleDetail';
  const openExperimental = async () => {
    const more = frame => nodes(panel(frame)).find(node => node.tag === 'button'
      && nodes(node).some(child => child.text === '展开其余 1 项'));
    const home = await next(frame => more(frame) || inventory(frame));
    assert(more(home), 'stale edits must not refresh the new inventory');
    event(more(home), 'click');
    const row = await next(frame => button(frame, '测试包'));
    event(button(row, '测试包'), 'click');
  };
  await openExperimental();
  const read = await next(details);
  assert.equal(read.generation, 41);
  assert.deepEqual(read.input, { name, language: 'zh' });
  reply(read, { ok: true, value: { status: 'found', path: 'docs/DETAIL.zh.md', markdown: '# 文档' } });
  const listed = await next(toggle);
  event(toggle(listed), 'click');
  const edit = await next(frame => frame.operation === 'panelRequest');
  assert.equal(edit.generation, 41);
  assert.equal(edit.method, 'setBundleEnabled');
  assert.deepEqual(edit.input, { name, enabled: true });
  send({ kind: 'update', snapshot: snapshot(null) });
  await next(frame => frame.kind === 'frame' && !panel(frame));
  send({ kind: 'update', snapshot: snapshot(42) });
  const reopened = await next(inventory);
  assert.equal(reopened.generation, 42);
  reply(edit, { ok: true, value: { application: 'restart-required', changed: true } });
  reply(reopened, result(false));
  await openExperimental();
  const frame = await next(frame => toggle(frame) || inventory(frame));
  assert.equal(toggle(frame)?.selected, false);
  await close();
});

async function inspectFixturePackage(t) {
  const { send, next, reply, event, locate, close } = startWorkspaceWorker(t);
  const request = method => next(message => message.operation === 'panelRequest' && message.method === method);
  send({ kind: 'show', snapshot: workspaceSnapshot({ manager: 51 }) });
  reply(await request('inventory'), { ok: true, value: { capabilities: { managementAvailable: true },
    plugins: [], bundles: [] } });
  event(await locate(node => node.tag === 'button' && node.label === '添加插件' && !node.disabled), 'click');
  const sources = await request('registries');
  assert.equal(sources.generation, 51);
  const registry = 'https://registry.npmjs.org/';
  reply(sources, { ok: true, value: { registry, resolved: registry, fallbackRegistries: [] } });
  const input = node => node.label === '包名或地址';
  const spec = 'dshr-fixture-bundle@1.0.0';
  event(await locate(input), 'change', { value: spec });
  event(await locate(node => input(node) && node.input?.value === spec), 'key', { key: 'Enter' });
  const inspection = await request('inspect');
  assert.equal(inspection.service, 'pluginManager');
  assert.equal(inspection.generation, 51);
  assert.equal(inspection.input.spec, spec);
  return { send, next, reply, request, close, inspection, spec, registry };
}

test('main slot uses the inspected package and recovers by the same install id', { timeout: 12000 }, async t => {
  const { reply, request, close, inspection, spec, registry } = await inspectFixturePackage(t);
  const name = 'dshr-fixture-bundle';
  reply(inspection, { ok: true, value: { status: 'accepted', kind: 'registry', bundle: true,
    registry, name, version: '1.0.0' } });
  const install = await request('installBundle');
  const { requestId } = install.input.options;
  assert.ok(requestId);
  assert.deepEqual(install.input, { spec, options: { enabled: false, requestId, registry } });
  reply(install, { ok: false, error: { message: 'reply lost' } });
  const resume = await request('waitForInstall');
  assert.deepEqual(resume.input, { id: requestId });
  reply(resume, { ok: true, value: { application: 'restart-required', changed: true,
    stage: 'enable', enabled: false, target: name, bundle: name, version: '1.0.0' } });
  assert.equal((await request('inventory')).generation, 51);
  await close();
});

test('main slot cancels registry inspection when its manager closes', { timeout: 12000 }, async t => {
  const { send, next, reply, close, inspection } = await inspectFixturePackage(t);
  send({ kind: 'update', snapshot: workspaceSnapshot({ manager: null }) });
  const cancel = await next(message => message.kind === 'cancel');
  assert.equal(cancel.request, inspection.request);
  reply(inspection, { ok: true, value: { status: 'accepted' } });
  send({ kind: 'update', snapshot: workspaceSnapshot({ manager: 52 }) });
  const reopened = await next(message => message.operation === 'panelRequest');
  assert.equal(reopened.generation, 52);
  assert.equal(reopened.method, 'inventory');
  await close();
});

test('locked settings form loads and edits through the active Core snapshot', { timeout: 12000 }, async t => {
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const show = generation => workspaceSnapshot({ sidebarSettings: { enabled: true, open: generation != null }, settingsGeneration: generation });
  const section = (enabled, revision) => ({ ns: 'ui-settings', revision, value: { enabled }, base: { enabled: true },
    user: { enabled }, secrets: [], schema: { uid: 4, refs: {
      3: { type: 'boolean', meta: { default: true } }, 4: { type: 'object', meta: {}, dict: { enabled: 3 } },
    } } });
  const describe = (enabled, revision) => ({ ok: true, value: { writable: true, namespaces: [section(enabled, revision)] } });
  const action = method => next(frame => frame.kind === 'action' && frame.method === method);
  const panel = frame => find(frame, node => node.seat === 'workspace.settings');
  const toggle = frame => nodes(panel(frame)).find(node => node.domRole === 'switch');
  send({ kind: 'show', snapshot: show(21) });
  const read = await action('describe');
  assert.equal(read.service, 'settings');
  assert.equal(read.generation, 21);
  reply(read, describe(true, 8));
  const first = await next(frame => toggle(frame)?.selected);
  event(toggle(first), 'click');
  const edit = await action('mutate');
  assert.deepEqual(edit.input, { ns: 'ui-settings', ops: [{ op: 'set', path: ['enabled'], value: false }], expectedRevision: 8 });
  reply(edit, { ok: true, value: section(false, 9) });
  reply(await action('describe'), describe(false, 9));
  const updated = await next(frame => toggle(frame)?.selected === false);
  const button = nodes(panel(updated)).find(node => node.tag === 'button' && node.label === '关闭');
  assert(button);
  event(button, 'click');
  const dismissed = await next(frame => frame.operation === 'closePanel');
  assert.equal(dismissed.generation, 21);
  send({ kind: 'update', snapshot: show(null) });
  await next(frame => frame.tree && !panel(frame));
  await close();
});

test('locked account Client follows the settings lifetime', { timeout: 15000 }, async t => {
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const show = id => workspaceSnapshot({ sidebarSettings: { enabled: true, open: id != null }, settingsGeneration: id });
  const action = op => next(frame => frame.kind === 'action' && frame.input?.operation === op);
  const button = (frame, label) => find(frame, row => row.tag === 'button' &&
    (row.label === label || nodes(row).some(n => n.text === label)));
  send({ kind: 'show', snapshot: show(47) });
  reply(await next(frame => frame.method === 'describe'), { ok: true,
    enabled: ['@deepseek-ai/dsh-client-ui-settings-account'], value: { writable: true, namespaces: [] } });
  const snapshot = (request, attempt, status = 'signed-out') => reply(request, { ok: true,
    value: { type: 'snapshot', state: { status, attempt, links: { usageUrl: 'https://example.test/usage', topUpUrl: 'https://example.test/top_up' } } } });
  snapshot(await action('watch'), null);
  const watch = await action('watch');
  const loginFrame = await next(frame => button(frame, '登录 DeepSeek'));
  const loginBtn = button(loginFrame, '登录 DeepSeek');
  assert.equal(loginBtn.style.noWrap, true);
  assert.equal(loginBtn.style.flexNone, true);
  event(loginBtn, 'click');
  const start = await action('startSignIn');
  assert.equal(start.input.client.locale, 'zh');
  const attempt = { id: 'one', phase: 'waiting-browser' };
  reply(start, { ok: true, value: { attempt } });
  snapshot(watch, attempt);
  const waiting = await action('watch');
  event(button(await next(frame => button(frame, '取消登录')), '取消登录'), 'click');
  const cancel = await action('cancelSignIn');
  assert.equal(cancel.input.id, 'one');
  reply(cancel, { ok: true });
  snapshot(waiting, null, 'credential-stored');
  const pending = new Set(['getProfile', 'getBalance', 'watch']);
  let subscription;
  while (pending.size) {
    const req = await next(frame => pending.has(frame.input?.operation));
    pending.delete(req.input.operation);
    if (req.input.operation === 'watch') subscription = req;
    else reply(req, { ok: true, value: null });
  }
  const account = await next(frame => button(frame, '通用设置') && button(frame, '账号与余额'));
  event(button(account, '通用设置'), 'click');
  const signedIn = await next(frame => button(frame, '退出登录'));
  event(button(signedIn, '退出登录'), 'click');
  reply(await next(frame => frame.method === 'accountTasks'), { ok: true, value: true });
  const confirming = await next(frame => button(frame, '确认退出'));
  event(button(confirming, '确认退出'), 'click');
  reply(await action('signOut'), { ok: true });
  send({ kind: 'update', snapshot: show(null) });
  await next(frame => frame.kind === 'cancel' && frame.request === subscription.request);
  await close();
});

test('Agent presets settings opens the original section and saves the PTC default', { timeout: 15000 }, async t => {
  registryRelease();
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const panel = frame => find(frame, node => node.seat === 'workspace.settings');
  const button = (frame, label) => nodes(panel(frame)).find(row => row.tag === 'button' &&
    (row.label === label || nodes(row).some(n => n.text === label)));
  const section = (ns, key, value) => ({ ns, revision: 7, value: { [key]: value }, user: {}, base: {}, secrets: [],
    schema: { uid: 2, refs: { 1: { type: typeof value, meta: {} },
      2: { type: 'object', meta: {}, dict: { [key]: 1 } } } } });
  const describe = (coding, id) => ({ ok: true, enabled: ['@deepseek-ai/dsh-client-ui-agent-preset'],
    value: { writable: true, namespaces: [section('ui-settings', 'enabled', coding),
      section('agent-preset-registry', 'selectedDefault', id)] } });
  const roster = selected => ({ ok: true, value: { presets: ['standard', 'ptc', 'minimal', 'chat', 'cordis']
    .map(id => ({ id, isDefault: id === selected })) } });
  const show = generation => workspaceSnapshot({ sidebarSettings: { enabled: true, open: true }, settingsGeneration: generation });
  send({ kind: 'show', snapshot: show(87) });
  reply(await next(f => f.method === 'describe'), describe(true, 'standard'));
  const tab = f => button(f, 'Agent 预设');
  event(tab(await next(tab)), 'click');
  reply(await next(f => f.method === 'agentPresets'), roster('standard'));
  const ptc = f => button(f, '设为新任务默认: PTC 模式');
  const shown = await next(ptc);
  for (const label of ['标准模式', 'PTC 模式', '极简模式', '聊天模式', '创造模式']) {
    assert(nodes(panel(shown)).some(n => n.text === label), label);
  }
  const cardsGrid = nodes(panel(shown)).find(n => n.style?.gridColumns >= 2);
  assert(cardsGrid?.style.fullWidth, 'Agent presets card grid fills options width');
  assert.equal(button(shown, '查看配置: PTC 模式')?.style?.flexNone, true);
  assert.equal(ptc(shown)?.style?.flexGrow, true);
  assert.equal(ptc(shown)?.style?.fullWidth, true);
  const helpBtn = nodes(panel(shown)).find(n => n.tag === 'button' && n !== ptc(shown)
    && n.label?.endsWith(': PTC 模式') && nodes(n).some(c => c.text));
  assert(helpBtn);
  assert.equal(helpBtn.style.noWrap, true);
  assert.equal(helpBtn.style.flexNone, true);
  event(button(shown, '查看配置: PTC 模式'), 'click');
  const read = await next(f => f.method === 'readPreset');
  assert.deepEqual(read.input, { id: 'ptc' });
  reply(read, { ok: true, value: { name: 'PTC', content: 'preset-ptc' } });
  const dialog = f => find(f, n => n.domRole === 'dialog' && n.label === '查看配置 · PTC 模式' && nodes(n).some(child => child.text === 'preset-ptc'));
  const preview = await next(dialog);
  event(nodes(dialog(preview)).find(n => n.tag === 'button' && n.label === '关闭'), 'click');
  event(ptc(await next(f => !dialog(f) && ptc(f))), 'click');
  const write = await next(f => f.method === 'mutate');
  assert.deepEqual(write.input, { ns: 'agent-preset-registry', expectedRevision: 7,
    ops: [{ op: 'set', path: ['selectedDefault'], value: 'ptc' }] });
  reply(write, { ok: true, value: { ...section('agent-preset-registry', 'selectedDefault', 'ptc'), revision: 8 } });
  await next(f => {
    if (f.method === 'agentPresets') reply(f, roster('ptc'));
    if (f.method === 'describe') reply(f, describe(true, 'ptc'));
    return button(f, '设为新任务默认: 标准模式');
  });
  await close();
});

test('locked settings contributions follow the profile and release the inventory tab', { timeout: 15000 }, async t => {
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const show = id => workspaceSnapshot({ sidebarSettings: { enabled: true, open: id != null }, settingsGeneration: id });
  const action = method => next(frame => frame.kind === 'action' && frame.method === method);
  const panel = frame => find(frame, node => node.seat === 'workspace.settings');
  const button = (frame, label) => nodes(panel(frame)).find(row => row.tag === 'button' &&
    (row.label === label || nodes(row).some(n => n.text === label)));
  const enabled = ['host-plugin-inventory', 'client-ui-settings-session-log', 'client-ui-settings-plugins',
    'client-ui-settings-models', 'client-ui-settings-plugin-inventory'].map(key => '@deepseek-ai/dsh-' + key);
  const section = (ns, schema) => ({ ns, revision: 4, value: { enabled: false }, user: {}, base: {}, secrets: [],
    schema: schema ?? { uid: 2, refs: { 1: { type: 'boolean', meta: {} }, 2: { type: 'object', meta: {}, dict: { enabled: 1 } } } } });
  const piAiSchema = {
    uid: 10,
    refs: {
      1: { type: 'const', value: 'openai-completions', meta: {} },
      2: { type: 'const', value: 'openai-responses', meta: {} },
      3: { type: 'const', value: 'anthropic-messages', meta: {} },
      4: { type: 'const', value: 'google-generative-ai', meta: {} },
      5: { type: 'union', list: [1, 2, 3, 4], meta: {} },
      6: { type: 'string', meta: {} },
      7: { type: 'object', dict: { api: 5, baseURL: 6, displayName: 6 }, meta: {} },
      8: { type: 'dict', inner: 7, meta: {} },
      10: { type: 'object', dict: { providers: 8 }, meta: {} },
    },
  };
  const value = { writable: true, namespaces: [section('ui-settings'), section('session-log-deepseek'), section('llm-deepseek'),
    section('llm-pi-ai', piAiSchema)] };
  const label = '在使用官方模型 API 时上传 Session Log';
  send({ kind: 'show', snapshot: show(31) });
  reply(await action('describe'), { ok: true, value, enabled });
  const rendered = await next(frame => button(frame, label));
  assert(!button(rendered, '内置插件'));
  for (const text of ['会话偏好', '数据管理', '版本与更新', '当前版本：0.4.0-rc.2']) {
    assert(nodes(panel(rendered)).some(node => node.text === text), text);
  }
  assert(!nodes(panel(rendered)).some(node => node.text === 'enabled'),
    'ui-settings-general must not render a duplicate raw enabled row');
  const optionsScroll = nodes(panel(rendered)).find(node => node.style?.scroll && node.style.fullWidth);
  assert.equal(optionsScroll?.style.flexDirection, 'column');
  const closeBtn = button(rendered, '关闭');
  assert.equal(closeBtn?.style?.flexNone, true);
  assert.equal(closeBtn?.style?.width, 28);
  assert.equal(closeBtn?.style?.height, 28);
  const description = nodes(panel(rendered)).find(n => n.tag === 'div'
    && n.children.length === 2 && n.children[0].children.some(text => text.text === label));
  assert.equal(description.style.flexDirection, 'column');
  assert.equal(description.style.flexGrow, true);
  assert.equal(description.style.minWidth, 0);
  event(button(rendered, '模型'), 'click');
  for (const operation of ['listProviders', 'listConfigurableProviders', 'describe']) {
    const request = await action('models');
    assert.equal(request.input.operation, operation);
    const value = operation === 'listProviders' ? [{ id: 'deepseek-official', name: 'DeepSeek' }]
      : operation === 'listConfigurableProviders' ? [
        { provider: 'deepseek-official', displayName: 'DeepSeek', settingsNs: 'llm-deepseek', settingsPath: [] },
        { provider: 'openai', displayName: 'OpenAI', settingsNs: 'llm-pi-ai', settingsPath: ['providers', 'openai'] },
      ] : {};
    reply(request, { ok: true, value });
  }
  const models = await next(frame => button(frame, '编辑 DeepSeek (deepseek-official)'));
  assert(!nodes(panel(models)).some(node => (node.text ?? '').includes('预览版说明')),
    '0.3 settings-models must not display web-only 0.2 preview notice');
  const editBtn = button(models, '编辑 DeepSeek (deepseek-official)');
  assert.equal(editBtn.style.flexNone, true);
  assert.equal(editBtn.style.noWrap, true);
  event(editBtn, 'click');
  const editor = await next(frame => nodes(panel(frame)).some(n => n.input?.masked));
  const maskedCard = nodes(panel(editor)).find(n => n.tag === 'li' && n.style?.padding
    && nodes(n).some(child => child.input?.masked));
  assert(maskedCard?.style.fullWidth, 'expanded model editor card keeps fullWidth');
  event(button(editor, '添加模型提供商'), 'click');
    const addMode = await next(frame => button(frame, '自定义模型 API'));
    assert(button(addMode, '第三方模型提供商'));
    event(button(addMode, '自定义模型 API'), 'click');
    const customForm = await next(frame => button(frame, '创建提供商') && button(frame, '添加模型'));
    event(button(customForm, '添加模型'), 'click');
    const checkbox = (frame, text) => nodes(panel(frame)).find(node => node.domRole === 'checkbox'
      && (node.label === text || nodes(node).some(child => child.text === text)));
    const withModel = await next(frame => checkbox(frame, '文本') && checkbox(frame, '图片'));
    assert.equal(checkbox(withModel, '图片').selected, false);
    event(checkbox(withModel, '图片'), 'click');
    await next(frame => checkbox(frame, '图片')?.selected === true);
    event(button(withModel, '通用设置'), 'click');
    const general = await next(frame => button(frame, label) || frame.method === 'pluginInventory');
    assert(button(general, label) && !button(general, '内置插件'));
    assert(!nodes(panel(general)).some(node => node.input?.masked));
  send({ kind: 'update', snapshot: show(null) });
  await next(frame => frame.tree && !panel(frame));
  send({ kind: 'update', snapshot: show(32) });
  reply(await action('describe'), { ok: true, value, enabled: [] });
  const reopened = await next(frame => button(frame, '显示代码工作视图'));
  assert(!button(reopened, '内置插件'));
  assert(!button(reopened, '模型'));
  assert(!button(reopened, label));
  await close();
});

test('registry card projects granted subagent limits without a model service', { timeout: 12000 }, async t => {
  registryRelease();
  const { send, next, reply, event, find, close } = startWorkspaceWorker(t);
  const panel = frame => find(frame, node => node.seat === 'workspace.main');
  const section = { ns: 'subagent', revision: 3, value: { maxDepth: 2 }, user: {}, base: {}, secrets: [],
    schema: { uid: 2, refs: { 1: { type: 'number', meta: { min: 1, max: 5 } },
      2: { type: 'object', meta: {}, dict: { maxDepth: 1 } } } } };
  send({ kind: 'show', snapshot: workspaceSnapshot({ manager: 66 }) });
  reply(await next(frame => frame.method === 'inventory'), {
    ok: true, value: { capabilities: { managementAvailable: true }, plugins: [], bundles: [] },
    forms: { ok: true, enabled: ['@deepseek-ai/dsh-client-ui-settings-subagent'],
      value: { writable: true, namespaces: [section] } } });
  const card = f => nodes(panel(f)).find(n => n.label?.includes('子代理'));
  event(card(await next(card)), 'click');
  const add = f => nodes(panel(f)).find(n => n.label === '最大嵌套深度 +');
  event(add(await next(add)), 'click');
  const change = await next(frame => frame.method === 'mutate');
  assert.equal(change.service, 'pluginManager');
  assert.deepEqual(change.input, { ns: 'subagent', expectedRevision: 3,
    ops: [{ op: 'set', path: ['maxDepth'], value: 3 }] });
  reply(change, { ok: true, value: { ...section, revision: 4, value: { maxDepth: 3 } } });
  await close();
});

test('plugin configuration cards edit through the current inventory', { timeout: 10000 }, async t => {
  const { send, next, reply, event, find, close } = startWorkspaceWorker(t);
  const panel = frame => find(frame, node => node.seat === 'workspace.main');
  const section = { ns: 'agent-loop', revision: 7, value: { maxParallelToolCalls: 4 }, user: {}, base: {}, secrets: [],
    schema: { uid: 2, refs: { 1: { type: 'number', meta: {} }, 2: { type: 'object', meta: {}, dict: { maxParallelToolCalls: 1 } } } } };
  send({ kind: 'show', snapshot: workspaceSnapshot({ manager: 62 }) });
  const inventory = await next(frame => frame.method === 'inventory');
  reply(inventory, { ok: true, value: { capabilities: { managementAvailable: true }, plugins: [], bundles: [] },
    forms: { ok: true, enabled: [], value: { writable: true, namespaces: [] } } });
  await next(panel);
  send({ kind: 'update', snapshot: workspaceSnapshot({ manager: 62, profileRevision: 1 }) });
  const refreshed = await next(frame => frame.method === 'inventory');
  assert.equal(refreshed.generation, 62);
  reply(refreshed, { ok: true, value: { capabilities: { managementAvailable: true }, plugins: [], bundles: [] },
    forms: { ok: true, enabled: ['@deepseek-ai/dsh-client-ui-settings-agent-loop'], value: { writable: true, namespaces: [section] } } });
  const card = frame => nodes(panel(frame)).find(node => node.label?.includes('Agent 循环'));
  event(card(await next(card)), 'click');
  const field = frame => nodes(panel(frame)).find(n => n.input && n.label !== '搜索插件名称');
  const buttonNamed = (frame, text) => nodes(panel(frame)).find(n => n.tag === 'button'
    && (n.label === text || nodes(n).some(c => c.text === text)));
  const save = frame => { const btn = buttonNamed(frame, '保存'); return btn && !btn.disabled ? btn : undefined; };
  const page = await next(field);
  assert.equal(field(page).input.value, '4');
  event(field(page), 'change', { value: 'abc' });
  const invalid = await next(frame => nodes(panel(frame)).some(n => n.text?.startsWith('请填数字')));
  assert(!save(invalid));
  event(field(invalid), 'change', { value: '3' });
  event(save(await next(save)), 'click');
  const write = await next(frame => frame.method === 'mutate');
  assert.equal(write.generation, 62);
  assert.equal(write.service, 'pluginManager');
  assert.deepEqual(write.input, { ns: 'agent-loop', expectedRevision: 7,
    ops: [{ op: 'set', path: ['maxParallelToolCalls'], value: 3 }] });
  const value = { maxParallelToolCalls: 3 };
  reply(write, { ok: true, value: { ...section, revision: 8, value, user: value } });
  const reset = frame => buttonNamed(frame, '恢复默认');
  const updated = await next(frame => reset(frame) && !save(frame) && buttonNamed(frame, '保存'));
  event(reset(updated), 'click');
  event(save(await next(save)), 'click');
  const clear = await next(frame => frame.method === 'mutate');
  assert.deepEqual(clear.input, { ns: 'agent-loop', expectedRevision: 8,
    ops: [{ op: 'unset', path: ['maxParallelToolCalls'] }] });
  reply(clear, { ok: false, error: { message: 'conflict' } });
  await next(frame => nodes(panel(frame)).some(n => n.text?.startsWith('本部署没有接受')));
  await close();
});

test('custom model provider fetch opens candidate picker, toggles via label and checkbox, and adopts selected models', { timeout: 15000 }, async t => {
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const panel = frame => find(frame, node => node.seat === 'workspace.settings');
  const button = (frame, label) => nodes(panel(frame)).find(row => row.tag === 'button' &&
    (row.label === label || nodes(row).some(n => n.text === label)));
  const action = method => next(frame => frame.kind === 'action' && frame.method === method);
  const piAiSchema = {
    uid: 10,
    refs: {
      1: { type: 'const', value: 'openai-completions', meta: {} },
      2: { type: 'const', value: 'openai-responses', meta: {} },
      3: { type: 'const', value: 'anthropic-messages', meta: {} },
      4: { type: 'const', value: 'google-generative-ai', meta: {} },
      5: { type: 'union', list: [1, 2, 3, 4], meta: {} },
      6: { type: 'string', meta: {} },
      7: { type: 'object', dict: { api: 5, baseURL: 6, displayName: 6 }, meta: {} },
      8: { type: 'dict', inner: 7, meta: {} },
      10: { type: 'object', dict: { providers: 8 }, meta: {} },
    },
  };
  send({ kind: 'show', snapshot: workspaceSnapshot({ sidebarSettings: { enabled: true, open: true }, settingsGeneration: 41 }) });
  reply(await action('describe'), {
    ok: true,
    enabled: ['@deepseek-ai/dsh-client-ui-settings-models'],
    value: {
      writable: true,
      namespaces: [
        { ns: 'llm-deepseek', revision: 1, value: {}, user: {}, base: {}, secrets: [], schema: { uid: 1, refs: { 1: { type: 'object', meta: {}, dict: {} } } } },
        { ns: 'llm-pi-ai', revision: 1, value: { providers: {} }, user: {}, base: {}, secrets: [], schema: piAiSchema },
      ],
    },
  });
  event(button(await next(frame => button(frame, '模型')), '模型'), 'click');
  for (const op of ['listProviders', 'listConfigurableProviders', 'describe']) {
    const req = await action('models');
    assert.equal(req.input.operation, op);
    reply(req, {
      ok: true,
      value: op === 'listConfigurableProviders'
        ? [{ provider: 'openai', displayName: 'OpenAI', settingsNs: 'llm-pi-ai', settingsPath: ['providers', 'openai'] }]
        : op === 'listProviders' ? [] : {},
    });
  }
  event(button(await next(frame => button(frame, '添加模型提供商')), '添加模型提供商'), 'click');
  event(button(await next(frame => button(frame, '自定义模型 API')), '自定义模型 API'), 'click');
  const form = await next(frame => button(frame, '获取可用模型'));
  const fetchBefore = button(form, '获取可用模型');
  assert.equal(fetchBefore.disabled, true);
  assert.equal(fetchBefore.title, '请先填写 API 地址，再获取。');
  const baseUrlInput = nodes(panel(form)).find(n => n.input && n.label === 'API 地址');
  event(baseUrlInput, 'change', { value: 'https://api.example.test/v1' });
  const ready = await next(frame => button(frame, '获取可用模型') && !button(frame, '获取可用模型').disabled);
  event(button(ready, '获取可用模型'), 'click');
  const discover = await action('models');
  assert.deepEqual(discover.input, {
    operation: 'discoverModels',
    ns: 'llm-pi-ai',
    request: { baseURL: 'https://api.example.test/v1', api: 'openai-completions' },
  });
  reply(discover, {
    ok: true,
    value: [{ id: 'gpt-4o', name: 'GPT-4o' }, { id: 'o3-mini', name: 'o3-mini' }],
  });
  const dialogOf = frame => nodes(panel(frame)).find(node => node.portal && node.domRole === 'dialog' && node.label === '选择模型');
  const picker = await next(frame => dialogOf(frame));
  const labels = nodes(dialogOf(picker)).filter(node => node.tag === 'label');
  assert.deepEqual(labels[0].events, ['click']);
  // Clicking the label toggles its checkbox once; clicking the checkbox also toggles once.
  event(labels[0], 'click');
  const afterLabel = await next(frame => nodes(dialogOf(frame)).filter(n => n.domRole === 'checkbox')[0]?.selected === false);
  const checkboxes = nodes(dialogOf(afterLabel)).filter(n => n.domRole === 'checkbox');
  assert.equal(checkboxes[1].selected, true);
  event(checkboxes[1], 'click');
  const afterCheckbox = await next(frame => nodes(dialogOf(frame)).filter(n => n.domRole === 'checkbox')[1]?.selected === false);
  event(nodes(dialogOf(afterCheckbox)).filter(n => n.tag === 'label')[0], 'click');
  const readyAdopt = await next(frame => nodes(dialogOf(frame)).filter(n => n.domRole === 'checkbox')[0]?.selected === true);
  event(button(readyAdopt, '更新列表'), 'click');
  const adopted = await next(frame => !dialogOf(frame) && nodes(panel(frame)).some(n => n.text === 'gpt-4o'));
  assert(!nodes(panel(adopted)).some(n => n.text === 'o3-mini'));
  const foldActions = nodes(panel(adopted)).find(n => n.tag === 'span' && n.children?.some(c => c.id === button(adopted, '获取可用模型')?.id));
  assert.equal(foldActions?.style?.flexNone, true);
  await close();
});

test('overridden model list fold header keeps 恢复默认 horizontal without wrapping', { timeout: 15000 }, async t => {
  const { close, send, next, event, reply, find } = startWorkspaceWorker(t);
  const panel = frame => find(frame, node => node.seat === 'workspace.settings');
  const button = (frame, label) => nodes(panel(frame)).find(row => row.tag === 'button' &&
    (row.label === label || nodes(row).some(n => n.text === label)));
  const action = method => next(frame => frame.kind === 'action' && frame.method === method);
  const dsConfig = { api: 'openai-completions', baseURL: 'https://api.example.test/v1', models: [{ id: 'deepseek-flash', name: 'DeepSeek-V4.1-Flash' }] };
  const piAiSchema = {
    uid: 10,
    refs: {
      1: { type: 'const', value: 'openai-completions', meta: {} },
      2: { type: 'union', list: [1], meta: {} },
      3: { type: 'string', meta: {} },
      4: { type: 'object', dict: { api: 2, baseURL: 3, displayName: 3 }, meta: {} },
      5: { type: 'dict', inner: 4, meta: {} },
      10: { type: 'object', dict: { providers: 5 }, meta: {} },
    },
  };
  send({ kind: 'show', snapshot: workspaceSnapshot({ sidebarSettings: { enabled: true, open: true }, settingsGeneration: 42 }) });
  reply(await action('describe'), {
    ok: true,
    enabled: ['@deepseek-ai/dsh-client-ui-settings-models'],
    value: {
      writable: true,
      namespaces: [
        { ns: 'llm-deepseek', revision: 1, value: {}, user: {}, base: {}, secrets: [], schema: { uid: 1, refs: { 1: { type: 'object', meta: {}, dict: {} } } } },
        { ns: 'llm-pi-ai', revision: 1, value: { providers: { ds: dsConfig } }, user: { providers: { ds: dsConfig } }, base: {}, secrets: [], schema: piAiSchema },
      ],
    },
  });
  event(button(await next(frame => button(frame, '模型')), '模型'), 'click');
  for (const op of ['listProviders', 'listConfigurableProviders', 'describe']) {
    const req = await action('models');
    reply(req, {
      ok: true,
      value: op === 'listProviders' ? [{ id: 'ds', name: 'ds' }]
        : op === 'listConfigurableProviders' ? [{ provider: 'ds', displayName: 'ds', settingsNs: 'llm-pi-ai', settingsPath: ['providers', 'ds'] }]
          : {},
    });
  }
  event(button(await next(frame => button(frame, '编辑 ds')), '编辑 ds'), 'click');
  const editor = await next(frame => button(frame, '恢复默认'));
  const resetBtn = button(editor, '恢复默认');
  assert.equal(resetBtn.style.flexNone, true);
  assert.equal(resetBtn.style.noWrap, true);
  const foldActions = nodes(panel(editor)).find(n => n.tag === 'span' && n.children?.some(c => c.id === button(editor, '获取可用模型')?.id));
  assert.equal(foldActions?.style?.flexNone, true);
  await close();
});

test('locked Workspace row menu opens rename, reveal, archiveAllSessions and delete dialogs', { timeout: 15000 }, async t => {
  const { close, send, find, next, event, locate, reply } = startWorkspaceWorker(t);
  const byId = Object.fromEntries(['a', 'b'].map((id, index) => [id, {
    id, title: 'Session ' + id.toUpperCase(), retainedBy: { mainView: id === 'a' ? 1 : 0 },
    cwd: 'C:/workspace', updatedAt: Date.now() - index * 120_000, blank: false,
  }]));
  let snapshot = {
    canNavigate: true, selected: 'a', expanded: { 'C:/workspace': true }, archivedFilter: 'default',
    appOpen: { enabled: true, apps: ['explorer'], icons: ['explorer'], preferred: 'explorer' },
    statuses: [],
    sessions: { phase: 'ready', byId, ids: ['a', 'b'], projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', items: [{
      workspaceId: 'C:/workspace', title: 'Workspace Alpha', path: 'C:/workspace',
      sessionIds: ['a', 'b'], createdAt: '2026-12-01T00:00:00.000Z',
    }], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  send({ kind: 'show', snapshot });

  const workspaceMenuButton = frame => find(frame, node => node.label === '工作区“Workspace Alpha”的操作');
  const workspaceMenu = frame => find(frame, node => node.portal && node.style?.positionAnchor === 'workspace-session-menu');
  const menuItem = (frame, label) => {
    const popup = workspaceMenu(frame);
    return popup && nodes(popup).find(node => node.domRole === 'menuitemradio' && nodes(node).some(child => child.text === label));
  };

  const ready = await next(frame => frame.kind === 'frame' && Boolean(workspaceMenuButton(frame)));
  event(workspaceMenuButton(ready), 'click');
  const opened = await next(frame =>
    frame.kind === 'frame'
    && menuItem(frame, '编辑工作区…')
    && menuItem(frame, '在文件夹显示')
    && menuItem(frame, '归档所有会话')
    && menuItem(frame, '删除工作区'));

  event(menuItem(opened, '在文件夹显示'), 'click');
  const launch = await next(frame => frame.kind === 'action' && frame.operation === 'launchApp');
  assert.deepEqual(launch, { kind: 'action', serial: 1, operation: 'launchApp', request: launch.request, app: 'explorer', path: 'C:/workspace' });
  reply(launch, { ok: true });

  const afterReveal = await next(frame => frame.kind === 'frame' && !workspaceMenu(frame));
  event(workspaceMenuButton(afterReveal), 'click');
  event(await locate(node => node.domRole === 'menuitemradio' && nodes(node).some(child => child.text === '编辑工作区…')), 'click');
  const renameDialog = frame => find(frame, node => node.portal && node.domRole === 'dialog' && node.label === '编辑工作区');
  const renaming = await next(frame => frame.kind === 'frame' && renameDialog(frame));
  const renameInput = find(renaming, node => node.nativeSlot === 'session-rename');
  assert.equal(renameInput.input.autoFocus, true);
  assert.equal(renameInput.input.value, 'Workspace Alpha');
  event(renameInput, 'change', { value: '  Renamed Alpha  ' });
  await next(frame => frame.kind === 'frame' && find(frame, node => node.nativeSlot === 'session-rename')?.input.value === '  Renamed Alpha  ');
  event(find(renaming, node => node.nativeSlot === 'session-rename'), 'key', { key: 'Enter' });
  const renameReq = await next(frame => frame.kind === 'action' && frame.operation === 'renameWorkspace');
  assert.deepEqual(renameReq, { kind: 'action', serial: 1, operation: 'renameWorkspace', id: 'C:/workspace', title: 'Renamed Alpha', request: renameReq.request });
  reply(renameReq, { ok: true });
  const afterRename = await next(frame => frame.kind === 'frame' && !renameDialog(frame));

  event(workspaceMenuButton(afterRename), 'click');
  event(await locate(node => node.domRole === 'menuitemradio' && nodes(node).some(child => child.text === '归档所有会话')), 'click');
  const activeArchive = await next(frame => frame.kind === 'action' && frame.operation === 'archiveAllWorkspaceSessions');
  assert.equal(activeArchive.id, 'C:/workspace');
  reply(activeArchive, { ok: false, code: 'workspace/sessions-active', sessions: ['a'] });
  const afterActiveNotice = await next(frame => frame.kind === 'frame' && find(frame, node => node.seat === 'workspace-notice' && nodes(node).some(child => child.text?.includes('正在执行任务'))));

  event(workspaceMenuButton(afterActiveNotice), 'click');
  event(await locate(node => node.domRole === 'menuitemradio' && nodes(node).some(child => child.text === '归档所有会话')), 'click');
  const doneArchive = await next(frame => frame.kind === 'action' && frame.operation === 'archiveAllWorkspaceSessions');
  reply(doneArchive, { ok: true, archived: ['a', 'b'] });
  const archivedToast = await next(frame => frame.kind === 'frame' && find(frame, node => node.seat === 'workspace-notice' && nodes(node).some(child => child.text === '已归档 2 个会话')));
  const filterBtn = find(archivedToast, node => node.tag === 'button' && nodes(node).some(child => child.text === '筛选已归档会话'));
  assert(filterBtn);
  event(filterBtn, 'click');
  assert.deepEqual(await next(frame => frame.kind === 'action' && frame.operation === 'filter'), {
    kind: 'action', serial: 1, operation: 'filter', filter: 'show',
  });

  event(workspaceMenuButton(archivedToast), 'click');
  event(await locate(node => node.domRole === 'menuitemradio' && nodes(node).some(child => child.text === '删除工作区')), 'click');
  const deleteDialog = frame => find(frame, node => node.portal && node.domRole === 'dialog' && node.label === '删除工作区');
  const deleting = await next(frame => frame.kind === 'frame' && deleteDialog(frame));
  const deleteBtn = nodes(deleteDialog(deleting)).find(node => node.tag === 'button' && nodes(node).some(child => child.text === '删除'));
  assert(deleteBtn);
  event(deleteBtn, 'click');
  const deleteReq = await next(frame => frame.kind === 'action' && frame.operation === 'deleteWorkspace');
  assert.equal(deleteReq.id, 'C:/workspace');
  reply(deleteReq, { ok: true });
  snapshot = { ...snapshot, workspaces: { ...snapshot.workspaces, items: [] } };
  send({ kind: 'update', snapshot });
  await next(frame => frame.kind === 'frame' && !deleteDialog(frame));
  await close();
});

test('sidebar.workspaces scroll chain keeps fullWidth and column layout down to every row', { timeout: 15000 }, async t => {
  const { close, send, find, next } = startWorkspaceWorker(t);
  send({ kind: 'show', snapshot: workspaceSnapshot({
    selected: 'first', expanded: { root: true },
    sessions: { phase: 'ready', ids: ['first', 'second'], byId: {
      first: { id: 'first', cwd: 'C:/workspace', title: 'Original session', blank: false, updatedAt: 1, retainedBy: { mainView: 0 } },
      second: { id: 'second', cwd: 'C:/workspace', title: 'Second', blank: false, updatedAt: 2, retainedBy: { mainView: 0 } },
    }, projectionsBySession: {} },
    workspaces: { phase: 'ready', state: 'ready', pinnedSessionIds: [], archivedSessionIds: [],
      items: [{ workspaceId: 'root', title: 'Work', path: 'C:/workspace', sessionIds: ['first', 'second'] }] },
  }) });
  const frame = await next(msg => msg.kind === 'frame' && find(msg, node => node.text === 'Original session'));
  const seat = find(frame, node => node.seat === 'sidebar.workspaces');
  assert(seat, 'missing sidebar.workspaces seat');
  const root = seat.children[0];
  assert.equal(root.style.flexDirection, 'column');
  assert.equal(root.style.fullWidth, true);
  assert.equal(root.style.flexGrow, true);
  assert.equal(root.style.minHeight, 0);

  const listArea = nodes(root).find(node => node.style.scroll === true);
  assert(listArea, 'missing scrollable sidebar list area');
  assert.equal(listArea.style.flexDirection, 'column');
  assert.equal(listArea.style.fullWidth, true);
  assert.equal(listArea.style.flexGrow, true);
  assert.equal(listArea.style.minHeight, 0);

  const tree = nodes(listArea).find(node => node.domRole === 'tree');
  assert(tree, 'missing tree inside list area');
  assert.equal(tree.style.flexDirection, 'column');
  assert.equal(tree.style.fullWidth, true);

  const group = tree.children.find(node => node.rowDrag?.kind === 'group' || node.rowDrag?.group || node.children?.some(child => child.style?.anchorName?.startsWith('hover-card:')));
  assert(group, 'missing GAkraW_groupSection container');
  assert.equal(group.style.flexDirection, 'column', 'GAkraW_groupSection must be column flex so fullWidth rows keep definite width');
  assert.equal(group.style.fullWidth, true, 'GAkraW_groupSection must span full width');

  const anchors = group.children.filter(node => node.style?.anchorName?.startsWith('hover-card:'));
  assert(anchors.length >= 3, `expected workspace + session hover-card wrappers, got ${anchors.length}`);
  for (const anchor of anchors) {
    assert.equal(anchor.style.flexDirection, 'column', `hover-card wrapper ${anchor.style.anchorName} must be column flex`);
    assert.equal(anchor.style.fullWidth, true, `hover-card wrapper ${anchor.style.anchorName} must be fullWidth`);
    const row = anchor.children.find(child => child.domRole === 'treeitem');
    assert(row, `missing treeitem row inside ${anchor.style.anchorName}`);
    assert.equal(row.style.fullWidth, true, `treeitem row ${row.id} must be fullWidth`);
  }
  await close();
});

test('plugin manager terminal settings use upstream field styles, wide 1-col grid, and resolve experimental bundle icons', { timeout: 15000 }, async t => {
  const { send, next, reply, event, find, close } = startWorkspaceWorker(t);
  const panel = frame => find(frame, node => node.seat === 'workspace.main');
  const svgMarkup = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" fill="#34d399"/></svg>';
  const svgDataUri = `data:image/svg+xml;base64,${Buffer.from(svgMarkup).toString('base64')}`;
  const section = {
    ns: 'pwsh-sandbox', revision: 12,
    value: { timeoutMs: 120000, maxOutputBytes: 64000 },
    user: { timeoutMs: 120000, maxOutputBytes: 64000 },
    base: { timeoutMs: 60000, maxOutputBytes: 32000 },
    secrets: [],
    schema: {
      uid: 3,
      refs: {
        1: { type: 'number', meta: { min: 1000 } },
        2: { type: 'number', meta: { min: 1024 } },
        3: { type: 'object', meta: {}, dict: { timeoutMs: 1, maxOutputBytes: 2 } },
      },
    },
  };
  const bundles = [
    {
      name: '@deepseek-ai/dsh-experimental-voice-input-bundle',
      enabled: false, official: true, availability: 'installation', optional: true,
      version: '0.4.0-rc.2', rows: [],
      meta: { title: { zh: '语音输入' }, icon: svgDataUri },
    },
    {
      name: '@deepseek-ai/dsh-read-aloud-bundle',
      enabled: false, official: true, availability: 'installation', optional: true,
      version: '0.4.0-rc.2', rows: [],
      meta: { title: { zh: '语音朗读' }, icon: 'https://invalid.example/missing.png' },
    },
  ];
  send({ kind: 'show', snapshot: workspaceSnapshot({ manager: 71 }) });
  reply(await next(frame => frame.method === 'inventory'), {
    ok: true,
    value: { capabilities: { managementAvailable: true }, plugins: [], bundles },
    forms: {
      ok: true,
      enabled: ['@deepseek-ai/dsh-client-ui-settings-shell'],
      value: { writable: true, namespaces: [section] },
    },
  });

  const terminalCard = f => nodes(panel(f)).find(n => n.label?.includes('终端'));
  const iconReady = f => {
    const all = nodes(panel(f));
    const voice = all.find(n => n.label?.includes('语音输入'));
    const broken = all.find(n => n.label?.includes('语音朗读'));
    return voice && broken
      && nodes(voice).some(n => n.svg?.includes('#34d399'))
      && nodes(broken).some(n => Boolean(n.svg));
  };
  const listed = await next(f => terminalCard(f) && iconReady(f));
  const voiceRow = nodes(panel(listed)).find(n => n.label?.includes('语音输入'));
  assert(nodes(voiceRow).every(n => !n.style?.hidden), 'resolved SVG bundle icon must not remain hidden');
  assert(!nodes(voiceRow).some(n => n.attrs?.['data-icon-loading'] !== undefined),
    'resolved SVG bundle icon must clear data-icon-loading');
  const brokenRow = nodes(panel(listed)).find(n => n.label?.includes('语音朗读'));
  assert(nodes(brokenRow).some(n => Boolean(n.svg)), 'broken bundle icon must fire onError and fall back to SVG artwork');

  event(terminalCard(listed), 'click');
  const detail = await next(f => nodes(panel(f)).some(n => n.text === '命令超时（毫秒）'));
  const all = nodes(panel(detail));
  const labelText = all.find(n => n.text === '命令超时（毫秒）');
  assert(labelText, 'expected 命令超时（毫秒） text');
  const labelNode = all.find(n => n.tag === 'label' && n.children?.includes(labelText));
  assert(labelNode, 'expected <label> element wrapping 命令超时（毫秒）');
  assert.equal(labelNode.style?.minWidth, 0, 'label must receive real upstream fields.module.css min-width: 0');
  assert.equal(labelNode.style?.fontSize, 13, 'label must receive real upstream fields.module.css font-size: 13px');
  assert.equal(labelNode.style?.fontWeight, 500, 'label must receive real upstream fields.module.css font-weight: 500');
  assert.equal(labelNode.style?.lineHeightScale, 1.5, 'label must receive real upstream fields.module.css line-height: 1.5');

  const labelGroup = all.find(n => n.children?.includes(labelNode));
  assert(labelGroup, 'expected labelGroup parent');
  assert.equal(labelGroup.style?.flexGrow, true, 'labelGroup must expand horizontally');
  assert.equal(labelGroup.style?.minWidth, 0, 'labelGroup must allow shrinking cleanly');
  assert.equal(labelGroup.style?.flexDirection, 'row', 'labelGroup must stay horizontal row');

  const inputNode = all.find(n => n.input && n.label !== '搜索插件名称');
  assert(inputNode, 'expected terminal settings input');
  assert.equal(inputNode.style?.fullWidth, true, 'input must stretch full width inside field');

  // Ensure the detail columns wrapper is never collapsed to a shrink-to-fit flex-row.
  const ancestorsOf = target => {
    const chain = [];
    const visit = (node, parents) => {
      if (node === target) { chain.push(...parents); return true; }
      for (const child of node.children ?? []) {
        if (visit(child, [...parents, node])) return true;
      }
      return false;
    };
    visit(panel(detail), []);
    return chain;
  };
  for (const anc of ancestorsOf(labelNode)) {
    if (anc.style?.cssLayout?.display === 'grid') {
      assert.equal(anc.style.fullWidth, true, 'grid detail container must span full width');
      if (anc.style.cssLayout.gridTemplateColumns?.length === 1) {
        assert.notEqual(anc.style.flexDirection, 'row',
          'single-column grid container must not degrade into shrink-to-fit flex-row');
      }
    }
  }
  await close();
});
