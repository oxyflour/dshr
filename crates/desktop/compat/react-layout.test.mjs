import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

import { nodes, startHostedWorker, workspaceSnapshot } from './react-test-worker.mjs';

test('session panel switches between docked and overlay across viewport resize', { timeout: 15000 }, async t => {
  const { close, send, find, next, event } = startHostedWorker(t, 'workspace');
  const sessionData = {
    phase: 'ready',
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'Owner', cwd: 'C:/Run/data/history workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  const workspacesData = {
    phase: 'ready',
    state: 'ready',
    items: [{ workspaceId: 'C:/Run/data/history workspace', path: 'C:/Run/data/history workspace', title: 'history workspace', sessionIds: ['owner'] }],
    pinnedSessionIds: [],
    archivedSessionIds: [],
  };
  const snapshot = workspaceSnapshot({
    selected: 'owner',
    sessions: sessionData,
    workspaces: workspacesData,
    sessionHeader: { session: 'owner', hideChrome: false, view: 'chat', tabs: true, trajectoryEnabled: true },
    subagentCatalog: {
      session: 'owner', enabled: true, running: ['one'],
      projections: { owner: { state: 'ready', values: { subagentCatalog: [{ id: 'one', label: 'Helper', name: 'one', createdAt: 1, mode: 'continuable' }] } } },
      team: null,
      entries: [{ id: 'one', label: 'Helper', name: 'one', createdAt: 1, mode: 'continuable' }],
    },
  });
  const aside = frame => find(frame, node => node.seat === 'conversation.chat.aside');
  const toggleButton = frame => {
    const header = find(frame, node => node.seat === 'conversation.session.header');
    return header ? nodes(header).find(node => node.tag === 'button' && /会话面板/.test(node.title ?? '')) : undefined;
  };

  send({ kind: 'show', snapshot });
  const wide = await next(frame => frame.kind === 'frame' && aside(frame) && nodes(aside(frame)).some(node => node.text?.includes('Helper')));
  assert.equal(toggleButton(wide)?.title, '隐藏会话面板');
  const toggleBtn = toggleButton(wide);
  const glyphSpan = toggleBtn.children.find(n => n.style?.gridTemplateColumnsRaw === '1fr');
  const collapsedSpan = toggleBtn.children.find(n => n.style?.gridTemplateColumnsRaw === '0fr');
  assert(glyphSpan, 'session panel toggle should include 1fr glyph collapse span');
  assert(collapsedSpan, 'session panel toggle should include 0fr collapsed part span');
  assert.equal(glyphSpan.style.fullWidth, undefined, '1fr glyph collapse span must not inherit synthetic fullWidth in flex-row button');
  assert.equal(glyphSpan.style.cssLayout?.width, undefined, '1fr glyph collapse span must not set cssLayout.width: 100%');
  assert.equal(collapsedSpan.style.fullWidth, undefined, '0fr collapsed part span must not inherit synthetic fullWidth');
  assert.equal(glyphSpan.children[0]?.style?.fullWidth, undefined, 'inner icon wrapper span must not inherit synthetic fullWidth');
  assert(
    nodes(aside(wide)).some(node => node.text?.includes('history workspace')),
    'session panel environment section must render ProjectRow workspace name',
  );
  const dockedPanel = find(wide, node => node.seat === 'session.panel');
  assert(dockedPanel, 'docked session.panel aside must be rendered');
  assert.equal(dockedPanel.style.width, 300, 'docked session.panel must resolve clamp width to 300px');
  assert.equal(dockedPanel.style.right, 8, 'docked session.panel must resolve right to --panel-edge (8px)');
  assert.equal(dockedPanel.style.fullWidth, undefined, 'docked session.panel must not fall back to fullWidth');

  send({ kind: 'viewport', viewportWidth: 720, viewportHeight: 800 });
  const narrow = await next(frame => frame.kind === 'frame' && toggleButton(frame)?.title === '显示会话面板');
  assert(!aside(narrow) || !nodes(aside(narrow)).some(node => node.text?.includes('Helper')));

  send({ kind: 'viewport', viewportWidth: 1280, viewportHeight: 800 });
  const reopened = await next(frame => frame.kind === 'frame' && aside(frame) && nodes(aside(frame)).some(node => node.text?.includes('Helper')));
  assert.equal(toggleButton(reopened)?.title, '隐藏会话面板');

  // Clicking "隐藏会话面板" must immediately unmount <aside> (no CSS animationend in GPUI).
  event(toggleButton(reopened), 'click');
  const hidden = await next(frame => frame.kind === 'frame' && toggleButton(frame)?.title === '显示会话面板' && !nodes(aside(frame) ?? {}).some(node => node.text?.includes('Helper')));
  assert.equal(toggleButton(hidden)?.title, '显示会话面板');

  // Clicking again re-opens it.
  event(toggleButton(hidden), 'click');
  const shownAgain = await next(frame => frame.kind === 'frame' && aside(frame) && nodes(aside(frame)).some(node => node.text?.includes('Helper')));
  assert.equal(toggleButton(shownAgain)?.title, '隐藏会话面板');

  // In narrow viewport (overlay mode), clicking toggle opens and closes <aside> immediately.
  send({ kind: 'viewport', viewportWidth: 720, viewportHeight: 800 });
  const narrowClosed = await next(frame => frame.kind === 'frame' && toggleButton(frame)?.title === '显示会话面板' && !nodes(aside(frame) ?? {}).some(node => node.text?.includes('Helper')));
  event(toggleButton(narrowClosed), 'click');
  const narrowOpen = await next(frame => frame.kind === 'frame' && toggleButton(frame)?.title === '隐藏会话面板' && nodes(aside(frame) ?? {}).some(node => node.text?.includes('Helper')));
  const overlayPanel = find(narrowOpen, node => node.seat === 'session.panel');
  assert(overlayPanel, 'overlay session.panel aside must be rendered');
  assert.equal(overlayPanel.style.width, 280, 'overlay session.panel must be 280px wide');
  assert.equal(overlayPanel.style.right, 8, 'overlay session.panel must resolve right to --panel-edge (8px)');
  event(toggleButton(narrowOpen), 'click');
  const narrowDismissed = await next(frame => frame.kind === 'frame' && toggleButton(frame)?.title === '显示会话面板' && !nodes(aside(frame) ?? {}).some(node => node.text?.includes('Helper')));
  assert.equal(toggleButton(narrowDismissed)?.title, '显示会话面板');

  await close();
});

test('right sidebar renders hosted tabs, native leaves, workspaceFiles RPC, and close action', { timeout: 15000 }, async t => {
  const { close, send, find, next, event, reply } = startHostedWorker(t, 'workspace');
  const right = frame => find(frame, node => node.seat === 'sidebar.right');
  const slot = (frame, name) => find(frame, node => node.nativeSlot === name);
  const sessionData = {
    phase: 'ready',
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'Owner', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  const showRight = rightSidebar => send({
    kind: 'update',
    snapshot: workspaceSnapshot({ selected: 'owner', sessions: sessionData, rightSidebar }),
  });

  send({ kind: 'show', snapshot: workspaceSnapshot({ selected: 'owner', sessions: sessionData, rightSidebar: { open: true, session: 'owner', activeKind: 'files', folder: '' } }) });
  const req = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'workspaceFiles' && msg.params?.command === undefined);
  assert.equal(req.params.operation, 'workspaceFiles');
  reply(req, { ok: true, entries: [{ name: 'README.md', dir: false }, { name: 'src', dir: true }] });
  const filesFrame = await next(frame => frame.kind === 'frame' && right(frame) && nodes(right(frame)).some(node => node.text?.includes('README.md')));
  assert(nodes(right(filesFrame)).some(node => node.text?.includes('src')));

  showRight({ open: true, session: 'owner', activeKind: 'terminal', terminal: { current: 't1', tabs: [{ id: 't1', name: 'pwsh' }], shells: [] } });
  await next(frame => frame.kind === 'frame' && slot(frame, 'sidebar-terminal'));

  showRight({ open: true, session: 'owner', activeKind: 'browser', browser: { url: 'https://example.com', browsing: true } });
  const browserFrame = await next(frame => frame.kind === 'frame' && slot(frame, 'sidebar-browser'));
  const closeBtn = nodes(right(browserFrame)).find(node => node.tag === 'button' && node.label === '收起右侧边栏');
  assert(closeBtn);
  event(closeBtn, 'click');
  assert.deepEqual(await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'rightSidebarLayout'), {
    kind: 'invoke', serial: 1, service: 'workspace', method: 'action',
    params: { operation: 'rightSidebarLayout', open: false, fullscreen: false },
  });

  showRight({ open: true, session: 'owner', activeKind: 'subagent', subagent: { title: 'Helper', running: true, continuable: true } });
  await next(frame => frame.kind === 'frame' && slot(frame, 'sidebar-subagent'));

  showRight({ open: true, session: 'owner', activeKind: 'document', document: { title: 'notes.md' } });
  await next(frame => frame.kind === 'frame' && slot(frame, 'sidebar-document'));

  showRight({ open: true, session: 'owner', activeKind: 'review', document: { title: '第 1 轮变更' } });
  await next(frame => frame.kind === 'frame' && slot(frame, 'sidebar-review'));

  showRight({ open: false });
  await next(frame => frame.kind === 'frame' && !right(frame) && !slot(frame, 'sidebar-browser'));

  await close();
});

test('left sidebar workspace browser keeps bounded scrollable flex layout', { timeout: 15000 }, async t => {
  const { close, send, find, next } = startHostedWorker(t, 'workspace');
  const sessionData = {
    phase: 'ready',
    ids: ['s1'],
    byId: { s1: { id: 's1', title: 'Session 1', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  const workspaces = {
    phase: 'ready',
    state: 'ready',
    items: [{ workspaceId: 'C:/workspace', path: 'C:/workspace', title: 'workspace', sessionIds: ['s1'] }],
    pinnedSessionIds: [],
    archivedSessionIds: [],
  };
  send({ kind: 'show', snapshot: workspaceSnapshot({ selected: 's1', sessions: sessionData, workspaces }) });
  const frame = await next(f => f.kind === 'frame' && find(f, n => n.seat === 'sidebar.workspaces'));
  const wsSeat = find(frame, n => n.seat === 'sidebar.workspaces');
  const all = nodes(wsSeat);
  const root = all.find(n => n.style?.flexDirection === 'column' && n.style?.flexGrow === true && n.style?.flexNone === false && n.style?.minHeight === 0 && n.style?.fullWidth === true);
  assert(root, 'GAkraW_root should have bounded flexGrow/minHeight/fullWidth');
  const listArea = all.find(n => n.style?.scroll === true && n.style?.flexGrow === true && n.style?.minHeight === 0);
  assert(listArea, 'data-sidebar-list-area should have scroll + flexGrow + minHeight: 0');
  await close();
});

test('right sidebar panel fills column width, renders guide, normalizes errors, previews files, and keeps tabs on fullscreen toggle', { timeout: 15000 }, async t => {
  const { close, send, find, next, event, reply } = startHostedWorker(t, 'workspace');
  const right = frame => find(frame, node => node.seat === 'sidebar.right');
  const sessionData = {
    phase: 'ready',
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'Owner', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  const showRight = rightSidebar => send({
    kind: 'update',
    snapshot: workspaceSnapshot({ selected: 'owner', sessions: sessionData, rightSidebar }),
  });

  // 1. Guide mode opens stock guide cards and panel is relative fullWidth (no absolute/width collapse).
  send({ kind: 'show', snapshot: workspaceSnapshot({ selected: 'owner', sessions: sessionData, rightSidebar: { open: true, session: 'owner', activeKind: 'guide', folder: '' } }) });
  const guideFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.text?.includes('文件')));
  const panelNode = nodes(right(guideFrame)).find(n => n.style?.clip === true && n.style?.fullWidth === true && n.style?.position === 'relative');
  assert(panelNode, 'acoR2W_panel should be relative, fullWidth, and clipped');
  assert(!nodes(right(guideFrame)).some(n => n.style?.position === 'absolute' && n.style?.right === 0), 'no absolute right:0 collapsed panel');
  const tablistNode = nodes(right(guideFrame)).find(n => n.domRole === 'tablist');
  assert.equal(tablistNode?.style?.fullWidth, true, 'qBtc6G_tabStrip should have fullWidth: true');
  const shellBtn = nodes(right(guideFrame)).find(n => n.tag === 'button' && n.label === '选择 Shell');
  assert.equal(shellBtn?.style?.width, 20, 'TerminalGuide 选择 Shell button should be 20px wide');
  assert.equal(shellBtn?.style?.height, 20, 'TerminalGuide 选择 Shell button should be 20px tall');

  // 2. Clicking 选择 Shell fetches shells through terminalShells RPC instead of returning empty array.
  event(shellBtn, 'click');
  const shellsReq = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'terminalShells');
  reply(shellsReq, { ok: true, shells: [{ path: 'C:\\Windows\\System32\\cmd.exe', name: 'Command Prompt' }] });
  const shellMenuFrame = await next(f => f.kind === 'frame' && nodes(f.tree).some(n => n.portal && nodes(n).some(c => c.text === 'Command Prompt')));
  assert(shellMenuFrame, 'shell menu must display Command Prompt returned by terminalShells RPC');
  event(shellBtn, 'click');

  // 3. Files mode + fullscreen toggle preserves README.md tab and sets sidebar.files seat with column flex chain.
  showRight({ open: true, session: 'owner', activeKind: 'files', folder: '', fullscreen: false });
  const req = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'workspaceFiles' && msg.params?.action === 'list');
  reply(req, { ok: true, entries: [{ name: 'README.md', dir: false }, { name: 'src', dir: true }] });
  const filesFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.text?.includes('README.md')));
  const filesSeat = find(filesFrame, n => n.seat === 'sidebar.files');
  assert(filesSeat, '4EiRdG_page must expose sidebar.files seat');
  const fileUl = nodes(filesSeat).find(n => n.tag === 'ul');
  assert.equal(fileUl?.style?.flexDirection, 'column', 'ZaWTnW_level must use column flex');
  assert.equal(fileUl?.style?.fullWidth, true, 'ZaWTnW_level must fill width');

  // Toggle fullscreen -> must NOT wipe README.md or re-invoke list with replaceTab.
  showRight({ open: true, session: 'owner', activeKind: 'files', folder: '', fullscreen: true });
  const fullFrame = await next(f => f.kind === 'frame' && right(f));
  assert(nodes(right(fullFrame)).some(n => n.text?.includes('README.md')), 'fullscreen toggle must keep files tab mounted');

  // Clicking README.md opens document preview and sends rightSidebarFile.
  const readmeBtn = nodes(right(filesFrame)).find(n => n.tag === 'button' && nodes(n).some(c => c.text?.includes('README.md')));
  assert(readmeBtn, 'README.md button must exist');
  event(readmeBtn, 'click');
  const fileOpen = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'rightSidebarFile');
  assert.equal(fileOpen.params.name, 'C:/workspace/README.md');
  assert.equal(fileOpen.params.dir, false);

  await close();
});

test('right sidebar fullscreen, split pane, and single terminal tab work without errors', { timeout: 15000 }, async t => {
  const { close, send, find, next, event } = startHostedWorker(t, 'workspace');
  const textOf = n => (n?.text ?? '') + (n?.children ?? []).map(textOf).join('');
  const right = f => find(f, n => n.seat === 'sidebar.right');
  const sessionData = {
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'Owner', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  const showRight = rightSidebar => send({
    kind: 'update',
    snapshot: workspaceSnapshot({ selected: 'owner', sessions: sessionData, rightSidebar }),
  });

  send({ kind: 'show', snapshot: workspaceSnapshot({ selected: 'owner', sessions: sessionData, rightSidebar: { open: true, session: 'owner', activeKind: 'guide', folder: '', fullscreen: false } }) });
  const guideFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.label === '全屏'));

  // 1. Fullscreen toggle emits rightSidebarLayout fullscreen=true then false.
  const fsBtn = nodes(right(guideFrame)).find(n => n.label === '全屏');
  event(fsBtn, 'focus');
  event(fsBtn, 'click');
  const fsOn = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'rightSidebarLayout' && msg.params?.fullscreen === true);
  assert.equal(fsOn.params.open, true);
  const fsOnFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.label === '退出全屏'));
  showRight({ open: true, session: 'owner', activeKind: 'guide', folder: '', fullscreen: true });
  const exitBtn = nodes(right(fsOnFrame)).find(n => n.label === '退出全屏');
  event(exitBtn, 'click');
  const fsOff = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'rightSidebarLayout' && msg.params?.fullscreen === false);
  assert.equal(fsOff.params.open, true);
  await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.label === '全屏'));
  showRight({ open: true, session: 'owner', activeKind: 'guide', folder: '', fullscreen: false });

  // 2. Split pane creates a second pane/tab without document.querySelectorAll errors.
  const splitFrameBefore = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.label === '分栏'));
  const splitBtn = nodes(right(splitFrameBefore)).find(n => n.label === '分栏');
  event(splitBtn, 'click');
  const splitFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).filter(n => n.domRole === 'tab').length >= 2);
  assert(nodes(right(splitFrame)).filter(n => n.domRole === 'tab').length >= 2, 'split should produce at least 2 tabs');
  const closeBtns = nodes(right(splitFrame)).filter(n => n.tag === 'button' && n.label === '关闭');
  assert(closeBtns.length >= 1);
  event(closeBtns.at(-1), 'click');
  const singleFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).filter(n => n.domRole === 'tab').length === 1);

  // 3. Clicking 新建终端 followed by host terminal snapshots keeps strictly 1 terminal tab.
  const termBtn = nodes(right(singleFrame)).find(n => n.label?.includes('新建终端'));
  assert(termBtn, '新建终端 button should exist');
  event(termBtn, 'click');
  await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.nativeSlot === 'sidebar-terminal'));
  showRight({ open: true, session: 'owner', activeKind: 'terminal', folder: '', fullscreen: false, terminal: { current: 't1', tabs: [{ id: 't1', name: 'cmd.exe' }], shells: [] } });
  showRight({ open: true, session: 'owner', activeKind: 'terminal', folder: '', fullscreen: false, terminal: { current: 't1', tabs: [{ id: 't1', name: 'cmd.exe' }], shells: [{ path: 'cmd.exe', name: 'cmd.exe' }] } });
  const termFrame = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.domRole === 'tab' && textOf(n).includes('cmd.exe')));
  const termTabs = nodes(right(termFrame)).filter(n => n.domRole === 'tab' && /cmd|终端/i.test(textOf(n)));
  assert.equal(termTabs.length, 1, `expected strictly 1 terminal tab, got ${JSON.stringify(termTabs.map(textOf))}`);

  await close();
});

test('session header mounts agent label slot inside top title row only when chrome is visible', { timeout: 12000 }, async t => {
  const { close, send, find, next } = startHostedWorker(t, 'workspace');
  const sessionData = {
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'history workspace', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  send({
    kind: 'show',
    snapshot: workspaceSnapshot({
      selected: 'owner',
      sessions: sessionData,
      sessionTitle: { session: 'owner', title: 'history workspace', rename: true },
      sessionHeader: { session: 'owner', hideChrome: false, tabs: true, view: 'chat', trajectoryEnabled: true },
    }),
  });
  const shown = await next(f => f.kind === 'frame' && find(f, n => n.seat === 'conversation.session.header'));
  const titleSeat = find(shown, n => n.seat === 'conversation.session.header.title');
  assert(titleSeat, 'header title seat should exist');
  const topRow = (titleSeat.children ?? [])[0];
  const tabRow = (titleSeat.children ?? [])[1];
  assert(nodes(topRow).some(n => n.nativeSlot === 'session-header-agent-label'),
    'session-header-agent-label should mount inside top title row');
  assert(!nodes(tabRow).some(n => n.nativeSlot === 'session-header-agent-label'),
    'session-header-agent-label must not render inside or below tab row');

  send({
    kind: 'update',
    snapshot: workspaceSnapshot({
      selected: 'owner',
      sessions: sessionData,
      sessionHeader: { session: 'owner', hideChrome: true, tabs: false, view: 'chat', trajectoryEnabled: false },
    }),
  });
  await next(f => f.kind === 'frame' && find(f, n => n.seat === 'conversation.session.header')
    && !nodes(find(f, n => n.seat === 'conversation.session.header')).some(n => n.nativeSlot === 'session-header-agent-label'));

  await close();
});

test('right sidebar tabCell keeps flexGrow across guide-to-files transition and session panel toggle defaults to ghost without border', { timeout: 15000 }, async t => {
  const { close, send, find, next, reply } = startHostedWorker(t, 'workspace');
  const right = frame => find(frame, node => node.seat === 'sidebar.right');
  const sessionData = {
    phase: 'ready',
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'Owner', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  const show = rightSidebar => send({
    kind: 'update',
    snapshot: workspaceSnapshot({
      selected: 'owner',
      sessions: sessionData,
      sessionTitle: { session: 'owner', title: 'Owner', rename: true },
      sessionHeader: { session: 'owner', hideChrome: false, tabs: true, view: 'chat' },
      rightSidebar,
    }),
  });

  // Frame 1: guide mode.
  send({
    kind: 'show',
    snapshot: workspaceSnapshot({
      selected: 'owner',
      sessions: sessionData,
      sessionTitle: { session: 'owner', title: 'Owner', rename: true },
      sessionHeader: { session: 'owner', hideChrome: false, tabs: true, view: 'chat' },
      rightSidebar: { open: true, session: 'owner', activeKind: 'guide', folder: '' },
    }),
  });
  const frame1 = await next(f => f.kind === 'frame' && right(f) && nodes(f.tree).some(n => n.label?.includes('会话面板')));
  const toggleBtn = nodes(frame1.tree).find(n => n.tag === 'button' && n.label?.includes('会话面板'));
  assert(toggleBtn, '会话面板 toggle button should resolve aria-labelledby onto label');
  assert.equal(toggleBtn.style?.borderColor, undefined, 'Button default variant=ghost must not emit borderColor');
  assert.equal(toggleBtn.style?.borderWidth, undefined, 'Button default variant=ghost must not emit borderWidth');

  // Frame 2: switch from guide to files (exercises projCache reuse on unchanged grid container).
  show({ open: true, session: 'owner', activeKind: 'files', folder: '' });
  const req = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'workspaceFiles' && msg.params?.action === 'list');
  reply(req, { ok: true, entries: [{ name: 'README.md', dir: false }] });
  const frame2 = await next(f => f.kind === 'frame' && right(f) && nodes(right(f)).some(n => n.text?.includes('README.md')));
  const tabCell = nodes(right(frame2)).find(n => n.style?.zIndex === 10);
  assert(tabCell, 'qBtc6G_tabCell should exist in files frame');
  assert.equal(tabCell.style?.flexGrow, true, 'qBtc6G_tabCell must retain flexGrow: true after cache reuse');
  assert.equal(tabCell.style?.gridColumnIndex, undefined, 'qBtc6G_tabCell must not leak raw gridColumnIndex');

  await close();
});

test('right sidebar browser address bar submits URLs without throwing host.append is not a function', { timeout: 15000 }, async t => {
  const controls = await readFile(new URL('./react-controls.mjs', import.meta.url), 'utf8');
  assert.match(controls, /\bappend\s*\(/, 'react-controls.mjs Element must define append()');
  assert.match(controls, /\bremove\s*\(\)/, 'react-controls.mjs Element must define remove()');

  const { close, send, find, next, event } = startHostedWorker(t, 'workspace');
  const sessionData = {
    phase: 'ready',
    ids: ['owner'],
    byId: { owner: { id: 'owner', title: 'Owner', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
    projectionsBySession: {},
  };
  send({
    kind: 'show',
    snapshot: workspaceSnapshot({
      selected: 'owner',
      sessions: sessionData,
      rightSidebar: { open: true, session: 'owner', activeKind: 'browser', folder: '', browser: { url: '', browsing: false } },
    }),
  });

  const browserInput = f => {
    const right = find(f, n => n.seat === 'sidebar.right');
    return right && nodes(right).find(n => n.tag === 'input' && (n.label === '输入 HTTP(S) 地址' || n.input?.placeholder === '输入 HTTP(S) 地址'));
  };
  let frame = await next(f => f.kind === 'frame' && browserInput(f));
  const right0 = find(frame, n => n.seat === 'sidebar.right');
  const toolbarForm = nodes(right0).find(n => n.tag === 'form');
  assert.equal(toolbarForm?.style?.fullWidth, true, 'browser toolbar <form> must stretch fullWidth');
  const viewportSlot = nodes(right0).find(n => n.nativeSlot === 'sidebar-browser');
  assert.equal(viewportSlot?.style?.fullWidth, true, 'sidebar-browser viewport must be fullWidth');
  assert.equal(viewportSlot?.style?.heightFraction, 1, 'sidebar-browser viewport must have heightFraction: 1');

  for (const submitted of ['https://www.baidu.com', 'baidu.com', 'javascript:alert(1)']) {
    const input = browserInput(frame);
    assert(input, `browser address input should remain mounted before submitting ${submitted}`);
    // Back-to-back change + Enter without waiting for an intermediate frame verifies flushSync.
    event(input, 'change', { value: submitted });
    event(input, 'key', { key: 'Enter' });
    const nav = await next(msg => msg.kind === 'invoke' && msg.params?.operation === 'rightSidebarBrowser' && msg.params?.action === 'navigate');
    assert.equal(nav.params.url, submitted);
    frame = await next(f => f.kind === 'frame' && browserInput(f));
    if (submitted === 'https://www.baidu.com' && nodes(find(frame, n => n.seat === 'sidebar.right')).some(n => n.text === '正在打开…')) {
      frame = await next(f => f.kind === 'frame' && !nodes(find(f, n => n.seat === 'sidebar.right')).some(n => n.text === '正在打开…'));
    }
    if (submitted === 'https://www.baidu.com') {
      assert.equal(nodes(find(frame, n => n.seat === 'sidebar.right')).some(n => n.text === '正在打开…'), false, 'stub iframe load must clear the 正在打开… loading overlay');
    }
  }

  await close();
});

test('host ErrorBoundary catches render failures and recovers on retry, and dispatch isolates event throws', async t => {
  const { mkdtemp, rm } = await import('node:fs/promises');
  const { createRequire } = await import('node:module');
  const { tmpdir } = await import('node:os');
  const { join, dirname } = await import('node:path');
  const { bundleHostedClient } = await import('./build-react-approval.mjs');
  const dir = await mkdtemp(join(tmpdir(), 'dshr-boundary-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundle = join(dir, 'host.cjs');
  await bundleHostedClient('react-host.mjs', bundle);
  const { createReactHost } = createRequire(import.meta.url)(bundle);
  const executable = process.env.DSHR_DESKTOP_DSH || join(process.env.LOCALAPPDATA, 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe');
  const asarPath = join(dirname(executable), 'resources', 'app.asar');
  const emitted = [];
  const host = createReactHost(asarPath, msg => emitted.push(msg), raw => emitted.push(JSON.parse(raw)));
  t.after(() => host.close());

  let shouldThrow = true;
  function FlakyPanel() {
    if (shouldThrow) throw new Error('panel exploded');
    return host.jsx('button', {
      type: 'button',
      onClick: () => { throw new Error('event exploded'); },
      children: '恢复正常',
    });
  }

  const origErr = console.error;
  console.error = () => {};
  try {
    const view = host.open({ kind: 'show', serial: 1 });
    host.mount(view, host.jsx(host.ErrorBoundary, { name: 'flaky', seat: 'test.flaky', children: host.jsx(FlakyPanel, {}) }));

    let frame = emitted.findLast(msg => msg.kind === 'frame');
    assert(frame, 'expected fallback frame');
    assert.equal(emitted.some(msg => msg.kind === 'error'), false, 'ErrorBoundary must not emit fatal client error');
    const all = nodes(frame.tree);
    assert(all.some(n => n.text?.includes('该面板加载失败：panel exploded')), 'expected localized fallback message');
    const retryBtn = all.find(n => n.tag === 'button' && (n.text === '重试' || nodes(n).some(c => c.text === '重试')));
    assert(retryBtn, 'expected retry button');

    shouldThrow = false;
    host.dispatch(view, { kind: 'event', serial: 1, id: retryBtn.id, event: 'click' });
    let recoveredBtn;
    for (let i = 0; i < 30; i++) {
      frame = emitted.findLast(msg => msg.kind === 'frame');
      recoveredBtn = nodes(frame?.tree).find(n => n.tag === 'button' && (n.text === '恢复正常' || nodes(n).some(c => c.text === '恢复正常')));
      if (recoveredBtn) break;
      await new Promise(resolve => setTimeout(resolve, 10));
    }
    assert(recoveredBtn, 'expected panel to recover after clicking retry');

    host.dispatch(view, { kind: 'event', serial: 1, id: recoveredBtn.id, event: 'click' });
    assert.equal(emitted.some(msg => msg.kind === 'error'), false, 'throwing event handler must not emit fatal client error');
  } finally {
    console.error = origErr;
  }
});
