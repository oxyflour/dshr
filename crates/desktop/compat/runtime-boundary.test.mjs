import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import { test } from 'node:test';
import { HistoryBatch } from './journal.mjs';

test('D-07 history admission requires a complete, ordered, workspace-local tree', () => {
  const root = { sessionId: 'root', seed: {
    header: { id: 'root', cwd: 'here' }, count: 1, inheritedEventCount: 0,
  } };
  const child = { sessionId: 'child', seed: {
    header: { id: 'child', cwd: 'here', parentSession: 'root' }, count: 0, inheritedEventCount: 0,
  } };
  const event = { sessionId: 'root', seed: { event: { seq: 0, type: 'session/start' } } };
  const tree = { root: [{ id: 'child' }] };
  function read(frames, workspace = 'here', catalogs = tree) {
    const batch = new HistoryBatch();
    for (const frame of frames) batch.push(frame);
    return batch.finish('root', workspace, catalogs);
  }
  assert.throws(() => read([root, child]));
  assert.throws(() => read([root, event]));
  assert.throws(() => read([event, root, child]));
  assert.throws(() => read([root, event, event, child]));
  assert.throws(() => read([child, root, event]));
  assert.throws(() => read([root, event, child], 'elsewhere'));
  assert.throws(() => read([root, event, child], 'here', {}));
  assert.deepEqual(read([root, event, child]).get('root').events, [event.seed.event]);
});

// Migration inventory only. The process-tree acceptance test in D-07.4 must
// eventually observe zero launches, including transient and fallback processes.
test('D-07 desktop process launch sites can only shrink', async () => {
  const src = new URL('../src/', import.meta.url);
  const legacy = new Map([
    ['compatibility_host.rs', ['Command::new']],
    ['sidebar_host.rs', ['desktop_node', 'SidebarHost::start']],
    // Explicit directory open only. Discovery has no process launcher.
    ['workspace_apps.rs', ['Command::new']],
    // Standalone comparison and session fixtures.
    ['react_host_parity.rs', ['Command::new']],
  ]);
  for (const path of await readdir(src, { recursive: true })) {
    if (!path.endsWith('.rs')) continue;
    const text = (await readFile(new URL(path.replaceAll('\\', '/'), src), 'utf8')).replaceAll('\r\n', '\n');
    const code = path === 'compatibility_host.rs' ? text.split(/^#\[cfg\(test\)\]\s*mod tests\b/m)[0] : text;
    const source = path === 'compatibility_host.rs' ? code.replace(/^#\[cfg\(test\)\]\nfn (run|prepare)\([\s\S]*?^}$/gm, '') : code;
    if (path === 'compatibility_host.rs') {
      assert.doesNotMatch(source, /include_str!\(".*host\.mjs"\)|\.spawn\(\)\?;/);
    }
    if (path === 'sidebar_host.rs') {
      assert.match(source, /#\[cfg\(test\)\]\s+pub\(crate\) fn comparison\([^}]+SidebarHost::start\(/);
    }
    const budget = legacy.get(path) ?? [];
    for (const match of source.matchAll(/(?<!fn )\b(Command::new|desktop_node|open_legacy_process|(?:Sidebar)?Host::start|start_worker)\s*(?:::<[^>]+>)?\s*\(/g)) {
      const index = budget.indexOf(match[1]);
      assert.notEqual(index, -1, 'D-07: review new launch in ' + path + ' via ' + match[1]);
      budget.splice(index, 1);
    }
    assert.doesNotMatch(source, /dsh-desktop-host/, path);
    assert.doesNotMatch(source, /react-approval\.bundle\.cjs|react-worker\.mjs|dshr-react-client-/, path);
    if (path === 'workspace_apps.rs') {
      assert.doesNotMatch(source.split('pub(super) fn open(')[0], /Command::new|ShellExecuteW|\.spawn\(/);
      assert.match(source, /pub\(super\) fn open\([\s\S]*?discover\(\)[\s\S]*?Command::new\(exe\)/);
    }
    if (path === 'code_highlights.rs') {
      const production = source.split(/#\[cfg\(test\)\]\s*mod tests/)[0];
      assert.match(production, /react_host::open_syntax\(\)/);
      assert.doesNotMatch(production, /DesktopCodeHighlighter/);
    }
    if (path === 'react_client.rs') {
      assert.match(source, /embedded::open\("syntax"\)/);
      assert.match(source, /embedded::open\(match self/);
      for (const mode of ['Approval', 'Questions', 'Composer', 'Input', 'Workspace', 'Tools', 'Trajectory']) {
        assert(source.includes(`Self::${mode} => "${mode.toLowerCase()}"`), mode);
      }
    }
    for (const call of source.matchAll(/ReactClient::(\w+)\.open\b/g)) {
      const owner = {
        Approval: 'approval', Composer: 'composer', Input: 'input', Questions: 'questions',
        Tools: 'tool_cards', Trajectory: 'trajectory', Workspace: 'workspace',
      }[call[1]];
      if (path === 'react_embedded.rs' && call.index > source.lastIndexOf('mod tests {')) continue;
      if (path === 'session_cordis.rs' && call[1] === 'Tools') continue;
      if (path === 'react_workspace_window_tests.rs' && call[1] === 'Workspace') continue;
      assert(owner && path === 'react_' + owner + '.rs', 'D-07: unexpected React client in ' + path);
    }
  }
});

test('D-07 opening a browser page or selecting a session cannot launch a supervisor', async () => {
  const read = path => readFile(new URL('../src/' + path + '.rs', import.meta.url), 'utf8');
  const view = await read('sidebar_webview');
  assert.doesNotMatch(view, /SidebarHost::|ensure_host|shared_host|desktop_node|Host::attach/);
  const sessions = await read('session_plugins');
  const main = await read('main');
  assert.match(main, /#\[cfg\(all\(windows,\s*test\)\)\]\s*mod sidebar_host;/);
  assert.match(main, /#\[cfg\(test\)\]\s*Some\("--compat-window"\)/);
  const backend = await read('compatibility_host');
  for (const item of ['pub(super) struct Host {', 'impl Host {', 'fn serve(', 'pub(super) fn prepare_bridge(']) {
    assert.ok(backend.replaceAll('\r\n','\n').includes('#[cfg(test)]\n' + item), item);
  }
  for (const code of [view, sessions, await read('conversation'), await read('workspace_panel')]) {
    assert.doesNotMatch(code, /SidebarHost|ensure_(?:session|desktop)_host|Host::attach|dshr:compat-attach|SessionPlugins/);
  }
  assert.doesNotMatch(view, /execute_javascript|\.command\(|\.permit\(|sidebar_host|__DSHR/);
  assert.match(sessions, /self\.show_session_catalog\(cx\)/);
  assert.match(sessions, /self\.show_folder\(scope,/);
});

test('D-07 opening a page never lends an MCP fleet to Core', async () => {
  const read = name => readFile(new URL('../src/' + name + '.rs', import.meta.url), 'utf8');
  const sidebar = await read('sidebar_host');
  assert.doesNotMatch(sidebar + await read('session_plugins'), /PendingMcp|mcpResult|\.mcp\.publish|enter_sidebar/);
  for (const id of ['mcp-manager', 'mcp-resources']) {
    assert(sidebar.includes('- id: ' + id + '\\n  disabled: true'));
  }
  const backend = await read('mcp');
  assert.doesNotMatch(backend, /Owner::Attached|Backend::Shared|enter_sidebar/);
  assert.match(backend, /#\[cfg\(test\)\]\s+Comparison\(McpChannel\)/);
  assert.match(backend, /DesktopMcp::open\(dshr_agent_core::plugin_runtime\(\)/);
  for (const file of ['permissions.mjs', 'host.mjs']) {
    assert.doesNotMatch(await readFile(new URL(file, import.meta.url), 'utf8'),
      /mountMcp|mcp\.mjs|dshr:mcp-|COMPAT_MCP|dshr:schedule-/);
  }
});

test('D-07 the sidebar cannot copy a session tree or create replacement sessions', async () => {
  const sidebar = await readFile(new URL('sidebar-host.mjs', import.meta.url), 'utf8');
  assert.doesNotMatch(sidebar, /node:fs|seedSessions|copyFile|resolveAgent|controller\.create\(|process\.env\.DSH_HOME/);
});

test('D-07 attachment and ordinary history selection never resume an Agent', async () => {
  const { apply } = await import('./sidebar-host.mjs');
  const cleanup = [];
  const sessionId = 'selected';
  const workspace = 'C:/test';
  let reads = 0, released = 0, resumes = 0, changed;
  const context = {
    provide(name, value) { assert.equal(name, 'sessionPersistence'); this[name] = value; },
    on() {}, plugin() { return { dispose() {} }; },
    inject(_, mount) { mount(this); },
    effect(mount) { cleanup.push(mount()); },
    sessions: { get() {} },
    sessionController: { async resolveAgent(id) {
      resumes++;
      return { agent: { id, session: { header: { cwd: workspace } } } };
    } },
    workingDirectory: { get: () => workspace, set: (_, path) => { changed = path; } },
    sessionQuery: { async observeSession(id) {
      reads++;
      return { header: { id, cwd: workspace }, projections: { values: { workingDirectory: workspace } },
        [Symbol.dispose]() { released++; } };
    } },
  };
  const listeners = new Set(process.listeners('message'));
  await apply(context, { shared: true });
  try {
    const receive = process.listeners('message').find(fn => !listeners.has(fn));
    const choose = { type: 'dshr:sidebar-activate', id: 'view', sessionId, workspace, workingDirectory: workspace };
    receive({ type: 'dshr:compat-attach', id: 'owner', sessionId,
      seed: { header: { id: sessionId, cwd: workspace }, count: 0, inheritedEventCount: 0 } });
    receive({ type: 'dshr:compat-attach', id: 'owner', config: { sessionId, workspace } });
    receive(choose);
    receive({ ...choose, sessionId: 'other' });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual([reads, released, resumes], [1, 1, 0]);
    receive({ ...choose, workingDirectory: workspace + '/sub' });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual([reads, released, resumes, changed], [2, 2, 0, undefined]);
  } finally {
    for (const dispose of cleanup.reverse()) dispose?.();
  }
});

test('D-07 the sidebar only reads the current Core selection and revokes stale handles', async () => {
  const { projectedSessions } = await import('./session-export.mjs');
  const { bind, service } = projectedSessions();
  const signal = new AbortController().signal;
  let released = 0;
  const journal = { forId: id => ({ observe: async () => ({
    header: { id }, cursor: 1, inheritedEventCount: 0, events: [{ seq: 0 }, { seq: 1 }],
    [Symbol.dispose]() { released++; },
  }) }) };
  assert.deepEqual(await service.list(), []);
  const first = bind('selected', journal, signal);
  assert.equal(await service.stat('other'), undefined);
  await assert.rejects(service.open('other', 'read'));
  await assert.rejects(service.open('selected', 'write'));
  await assert.rejects(service.create({ id: 'other' }));
  const [row] = await service.list();
  assert.equal(row.header.id, 'selected');
  const handle = await service.open('selected', 'read');
  assert.deepEqual((await handle.read(1)).events, [{ seq: 1 }]);
  const second = bind('selected', journal, signal);
  first();
  assert.notEqual((await service.stat('selected')).revision, row.revision);
  await assert.rejects(handle.read());
  await handle.close();
  await handle.close();
  assert.equal(released, 3);
  second();
  assert.deepEqual(await service.list(), []);
  const rust = await readFile(new URL('../src/compatibility_host.rs', import.meta.url), 'utf8');
  const product = rust.split(/^#\[cfg\(test\)\]\s*mod tests\b/m)[0];
  assert.doesNotMatch(product, /selected_artifact|dsh\/sessions/);
  const launcher = await readFile(new URL('../src/sidebar_host.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(launcher, /home\.join\("sessions"\)|workingDirectory|session-persistence-jsonl\\n  disabled: false/);
});

test('D-07 export pins child logs for the calling request only', async () => {
  const { projectedSessions } = await import('./session-export.mjs');
  const { requestView, service } = projectedSessions();
  const child = { header: { id: 'child' }, events: [{ seq: 0 }], cursor: 0 };
  await Promise.all([
    requestView.run(new Map([['child', child]]), async () => {
      const handle = await service.open('child', 'read');
      assert.deepEqual((await handle.read()).events, child.events);
      assert.equal((await service.list()).length, 1);
      await handle.close();
      await assert.rejects(handle.read());
      await assert.rejects(service.open('child', 'write'));
    }),
    (async () => {
      assert.deepEqual(await service.list(), []);
      await assert.rejects(service.open('child', 'read'));
    })(),
  ]);
});

test('D-07 concurrent tool calls only see their own frozen Core projection', async () => {
  const source = '../../plugin-host/src/desktop-mcp-dispatch.mjs';
  for (const file of ['mcp.mjs', source]) {
    assert.doesNotMatch(await readFile(new URL(file, import.meta.url), 'utf8'),
      /sessions\.(?:enter|prepare|create)|ownedSessions|acquireSession|\.live\b/, file);
  }
  const { createMcpDispatch } = await import(source);
  const name = 'mcp__fixture__read';
  const tool = { output: { schema: {} } };
  const projections = new Map();
  const dispatch = createMcpDispatch({
    get: () => undefined,
    tools: {
      definitions: () => [{ name }],
      schemas: () => [{ name }],
      executable: () => tool,
      capture(exec) { projections.set(exec.callId, exec.agent.session); },
    },
  }, 'root', {
    scope: 'data:text/javascript,export default null', unscoped: true,
    pipeline: 'data:text/javascript,' + encodeURIComponent(`
      export class ToolExecutionPipeline {
        constructor(ctx) { this.ctx = ctx; }
        async prepare(exec) {
          if (!exec.parent || exec.rootCallId !== (exec.callId === 'inner' ? 'code' : exec.callId)) {
            throw Error('missing outer call');
          }
          return { kind: 'dispatch', exec };
        }
        async dispatch(exec) { this.ctx.tools.capture(exec); }
        async complete() { return { content: [], value: 'ptc-only', meta: { label: 'standard' } }; }
      }`),
  });
  const signal = new AbortController().signal;
  const catalog = await dispatch({ operation: 'catalog', session: 'root' }, signal);
  const request = { operation: 'execute', name, rootSession: 'root', session: 'child',
    workspace: 'workspace', arguments: '{}', generation: catalog.definitions[0].generation };
  assert.equal(await dispatch({ ...request, rootSession: 'other' }, signal), null);
  assert.equal(await dispatch({ ...request, generation: -1 }, signal), null);
  assert.equal(projections.size, 0);
  const delegated = { ...request, parentSession: 'root', delegationDepth: 1,
    modelSelection: { provider: 'fixture', model: 'vision' } };
  const normal = await Promise.all(['a', 'b'].map(callId => dispatch({ ...delegated, callId }, signal)));
  for (const result of normal) {
    assert.equal(Object.hasOwn(result, 'value'), false);
    assert.deepEqual(result.meta, { label: 'standard' });
  }
  const nested = await dispatch({ ...delegated, callId: 'inner', rootCallId: 'code' }, signal);
  assert.equal(nested.value, 'ptc-only');
  assert.equal(Object.hasOwn(nested, 'meta'), false);
  assert.equal(projections.size, 3);
  assert.notEqual(projections.get('a'), projections.get('b'));
  for (const session of projections.values()) {
    assert.ok(Object.isFrozen(session) && Object.isFrozen(session.header));
    const { requestHeader, ...identity } = session;
    const route = requestHeader();
    assert.ok(Object.isFrozen(route) && Object.isFrozen(route.config));
    assert.deepEqual(route.config, { provider: 'fixture', model: 'vision' });
    assert.deepEqual(identity, { id: 'child', header: { id: 'child', cwd: 'workspace',
      origin: 'subagent', parentSession: 'root', delegationDepth: 1 } });
  }
});

test('D-07 shared React runtime has no process transport or Host discovery', async () => {
  for (const name of ['react-runtime.mjs', 'react-input.mjs', 'react-libnode.mjs', 'react-libnode-assets.mjs', 'react-libnode-cordis.mjs', 'react-embedded-input.mjs', 'libnode-syntax.js']) {
    const source = await readFile(new URL(name, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /\bprocess\s*\.|\bfetch\s*\(|dsh-desktop-host|node:(child_process|readline)/, name);
  }
});

test('feedback and export use Core logs without bootstrapping a session Host', async () => {
  for (const name of ['session_export', 'session_feedback', 'feedback_core', 'export_core', 'react_workspace', 'session_subagents']) {
    const source = await readFile(new URL('../src/' + name + '.rs', import.meta.url), 'utf8');
    assert.doesNotMatch(source, /selected_session_host|desktop_host_connection|Host::attach/, name);
  }
  for (const name of ['desktop-plugin', 'desktop-export', 'desktop-profile', 'desktop-reference', 'desktop-applications']) {
    const source = await readFile(new URL('../../plugin-host/src/' + name + '.mjs', import.meta.url), 'utf8');
    assert.doesNotMatch(source, /dsh-desktop-host|sessionController|resolveAgent|child_process/, name);
  }
});

test('D-07 file and review cards cannot acquire a session host', async () => {
  const src = new URL('../src/', import.meta.url);
  const cards = await readFile(new URL('react_tool_cards.rs', src), 'utf8');
  assert.doesNotMatch(cards, /selected_session_host|run_selected_host_request|authenticated_host/);
  assert.match(cards, /input_catalog::skills\(/);
  const routes = await readFile(new URL('session_plugins.rs', src), 'utf8');
  const dock = await readFile(new URL('react_review.rs', src), 'utf8');
  assert.doesNotMatch(routes + cards, /SidebarItem::Review/);
  const route = routes.slice(routes.indexOf('fn open_workspace_sidebar'), routes.indexOf('fn can_open_session_plugins'));
  assert.match(route, /self\.open_docked_file\(scope, &file, cx\)/);
  assert.doesNotMatch(route + cards, /open_embedded_sidebar|ensure_session_host|SidebarRequest|uses_browser_preview/);
  const child = await readFile(new URL('child_panel.rs', src), 'utf8');
  assert.match(child, /store\s*\.subagent_history\(/);
  assert.doesNotMatch(child, /ensure_(?:desktop|session)_host|SidebarHost::start|open_embedded_sidebar|Host::attach/);
  assert.doesNotMatch(await readFile(new URL('file_preview.rs', src), 'utf8'), /childSessionId|SidebarItem/);
  assert.doesNotMatch(dock, /ensure_(?:desktop|session)_host|SidebarHost::start|open_embedded_sidebar/);
  assert.match(dock, /this\.open_selected_preview\(\s*scope,\s*this\.react_tool_cards\.client\.serial,\s*address,\s*None,\s*true,\s*cx,?\s*\)/);
  assert.doesNotMatch(await readFile(new URL('sidebar_webview.rs', src), 'utf8'), /SidebarRequest|SidebarTab|\.resources/);
  assert.match(cards, /self\.show_review\(card, seq, turn, index, cx\)/);
  assert.match(await readFile(new URL('react_input_services.rs', src), 'utf8'), /input_catalog::skills\(/);
  for (const name of ['request_presented_file', 'run_file_request']) {
    const start = cards.indexOf('    fn ' + name + '(');
    assert.ok(start >= 0);
    const body = cards.slice(start, cards.indexOf('\n    }', start));
    assert.doesNotMatch(body, /selected_session_host|run_selected_host_request|authenticated_host/);
    assert.match(body, /action\.local\(|workspace_read::execute\(/);
  }
  for (const file of ['react_file_menu.rs', 'react_presented_files.rs']) {
    const source = await readFile(new URL(file, src), 'utf8');
    assert.match(source, /#\[cfg\(test\)\]\s+pub\(super\) async fn execute\(/);
  }
});

test('D-07 desktop adapters reuse the shared Cordis transport', async () => {
  const src = new URL('../../plugin-host/src/', import.meta.url);
  const read = name => readFile(new URL(name, src), 'utf8');
  const host = await read('desktop_shared.rs');
  assert.match(host, /SharedTransport::spawn\(/);
  assert.match(host, /include_str!\("shared-transport\.mjs"\)/);
  const dispatcher = await read('desktop-shared.mjs');
  assert.match(dispatcher, /serveShared\(/);
  assert.doesNotMatch(dispatcher, /dsh-desktop-host|sessionController|resolveAgent|child_process/);
  for (const service of ['reference', 'applications', 'export']) {
    const adapter = await read('desktop_' + service + '.rs');
    assert.match(adapter, /owner\.acquire\(/);
    assert.doesNotMatch(adapter, /Executor::|SharedTransport::|Command::|\.spawn\(/);
    assert.doesNotMatch(await read('desktop-' + service + '.mjs'), /serveExecutor|new Context\(/);
  }
  for (const path of await readdir(src)) {
    if (!path.endsWith('.rs')) continue;
    assert.doesNotMatch(await read(path), /\bopen_desktop_plugin\s*\(/, path);
  }
});

test('D-07 desktop model discovery and streaming cannot spawn another executor', async () => {
  const src = new URL('../../plugin-host/src/', import.meta.url);
  const read = name => readFile(new URL(name, src), 'utf8');
  const rust = await read('model.rs');
  const desktop = rust.slice(rust.indexOf('pub async fn open_desktop('), rust.indexOf('async fn read('));
  assert.match(desktop, /owner\.acquire\(executable, home\)/);
  assert.doesNotMatch(desktop, /Executor::|SharedTransport::|Command::|\.spawn\(|\.env\(/);
  const launcher = await read('executor.rs');
  assert.doesNotMatch(launcher.slice(launcher.indexOf('async fn open_model_source'),
    launcher.indexOf('async fn open_source(')), /desktop_node_command|desktop_installation/);
  for (const file of ['desktop_shared.rs', 'model.rs']) {
    assert.match(await read(file), /include_str!\("model-session\.mjs"\)/);
  }
  const scope = await read('model-session.mjs');
  assert.doesNotMatch(scope, /serveExecutor|process\.env\.DSHR_MODEL_CREDENTIAL|node:child_process/);
});

test('D-07 scoped backend tools share the Cordis transport and CLI implementations', async () => {
  const src = new URL('../../plugin-host/src/', import.meta.url);
  const read = name => readFile(new URL(name, src), 'utf8');
  for (const path of ['executor.rs', 'desktop_shared.rs']) {
    assert.match(await read(path), /include_str!\("scoped-tools\.mjs"\)/);
  }
  const scope = await read('executor-scope.rs');
  assert.match(scope, /owner\.acquire\(/);
  assert.doesNotMatch(scope, /Command::|SharedTransport::spawn|\.spawn\(/);
  assert.doesNotMatch(await read('scoped-tools.mjs'),
    /sessions\.(prepare|enter)|resolveAgent|dsh-desktop-host|serveExecutor|node:child_process/);
  for (const name of ['office.rs', 'workspace_changes.rs', 'workspace_dependency_tool.rs',
    '../../agent-core/src/cli.rs', '../../agent-core/src/team_board.rs',
    '../../agent-core/src/skills_cli.rs', '../../agent-core/src/shell_cli.rs']) {
    const code = await read(name);
    assert.match(code, /ToolWorker::for_desktop_scope\(/);
    assert.doesNotMatch(code, /ToolWorker::for_desktop\(/);
  }
});

test('D-07 callback listeners exist only for the granted operation and exact route', async t => {
  const { callbackEndpoint } = await import('../../plugin-host/src/desktop-callback.mjs');
  let dispose;
  const endpoint = callbackEndpoint({ effect(run) { dispose = run(); } },
    { method: 'begin', path: '/return', index: 1 });
  t.after(() => dispose());
  const route = { kind: 'exact', path: '/return', handler: (_req, res) => res.writeHead(204).end() };
  assert.deepEqual(await endpoint.argumentsFor('status', []), []);
  assert.throws(() => endpoint.service.register(route));
  const args = await endpoint.argumentsFor('begin', ['client', 'desktop']);
  const origin = args[1];
  assert.deepEqual(args, ['client', origin, 'desktop']);
  assert.match(origin, /^http:\/\/127\.0\.0\.1:\d+$/);
  assert.throws(() => endpoint.service.register({ ...route, path: '/' }));
  const close = endpoint.service.register(route);
  assert.throws(() => endpoint.service.register(route));
  assert.equal((await fetch(origin)).status, 404);
  assert.equal((await fetch(origin + '/return', { method: 'POST' })).status, 404);
  assert.equal((await fetch(origin + '/return?state=test')).status, 204);
  close();
  await assert.rejects(fetch(origin));
  const [, second] = await endpoint.argumentsFor('begin', ['client']);
  endpoint.service.register(route);
  close();
  assert.equal((await fetch(second + '/return')).status, 204);
  dispose();
  await assert.rejects(fetch(second));
});

test('D-07 shared desktop profile mounts only Core-selected registrations', async () => {
  const src = new URL('../../plugin-host/src/', import.meta.url);
  const read = name => readFile(new URL(name, src), 'utf8');
  const loader = await read('desktop-profile.mjs');
  assert.match(loader, /composeProfile\(location,/);
  assert.match(loader, /await callHost\('profile\/bind', await declarations\(/);
  assert.match(loader, /if \(mount\.includes\(entry\.id\)\) \{[^}]*\{ providers, native \} = bindings\[entry\.id\]/);
  assert.match(loader, /await handle\.run\(plugins\.get\(entry\.id\), entry\)/);
  assert.match(loader, /const unload = await callHost\('profile\/unmount'/);
  assert.match(loader, /await disposeExecutions\(unload\)/);
  assert.doesNotMatch(loader, /activeEntries|\.users(?:\+\+|--)|verifyBindings/);
  assert.match(loader, /entry\.name !== name/);
  assert.doesNotMatch(loader, /boot\.boot\(|mountRootInclude|bootProfile\(/);
  for (const name of ['desktop-profile', 'desktop-shared', 'desktop-mcp-dispatch']) {
    assert.doesNotMatch(await read(name + '.mjs'),
      /sessions\.(prepare|enter)|resolveAgent|dsh-desktop-host|serveExecutor|node:child_process/, name);
  }
  const timer = await read('desktop_schedule.rs');
  assert.match(timer, /DesktopProfile::reserve/);
  assert.doesNotMatch(timer, /Executor::|include_str!|SharedTransport::|Command::/);
  assert.doesNotMatch(await read('desktop-schedule.mjs'), /serveExecutor|new Context\(|root\.plugin\(/);
  const caller = await read('desktop_mcp.rs');
  assert.match(caller, /DesktopProfile::acquire/);
  assert.doesNotMatch(caller, /Executor::|include_str!|SharedTransport::|Command::/);
});

test('D-07 Core owns the runtime and command discovery has no Host connection', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const root = await read('../../agent-core/src/runtime.rs');
  assert.equal(root.match(/Context::new\(/g)?.length, 1);
  assert.match(root, /with_isolated_service/);
  for (const crate of ['agent-core', 'plugin-host']) {
    const src = new URL('../../' + crate + '/src/', import.meta.url);
    for (const path of await readdir(src, { recursive: true })) {
      if (!path.endsWith('.rs') || (crate === 'agent-core' && path === 'runtime.rs')) continue;
      const code = await readFile(new URL(path.replaceAll('\\', '/'), src), 'utf8');
      assert.doesNotMatch(code, /\bContext::new\(\)/, path);
    }
  }
  assert.doesNotMatch(await read('../../plugin-host/src/desktop_shared.rs'), /static SLOT/);
  assert.doesNotMatch(await read('../src/react_input.rs'), /selected_session_host|connect_input_services|Frame::Connect/);
  assert.doesNotMatch(await read('../src/agent_presets.rs'), /turn_tool_host|wait_for_catalog/);
  assert.doesNotMatch(await read('../src/react_input_services.rs'), /authenticated_host|reqwest|catalogFallback|\/api\//);
  assert.doesNotMatch(await read('react-embedded-input.mjs'), /catalogFallback|remoteCatalog|kind: 'connect'/);
});

test('D-07 toolbar declarations and command admission never consume a Host catalog', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  for (const file of ['sidebar-host.mjs', 'permissions.mjs', '../src/sidebar_host.rs',
    '../src/stock_turn.rs', '../src/session_plan.rs', '../src/session_commands.rs',
    '../src/delegation_preferences/menu.rs']) {
    const source = (await read(file)).split('#[test]')[0];
    assert.doesNotMatch(source, /delegationPath|comparison-catalog|mountDelegation|desktop-subagents|delegation_preferences::FILE|load_snapshot/, file);
  }
  assert.doesNotMatch(await read('permissions.mjs'), /node:fs|compositionInventory|subagentCatalogsPath/);
  assert.doesNotMatch(await read('journal.mjs'), /agentPresets|defaultPreset/);
  const host = await read('../src/compatibility_host.rs');
  const product = host.split('pub(super) fn prepare_bridge(')[1].split('\n}')[0];
  assert.doesNotMatch(product, /comparison-catalog|schedule\.mjs/);
  const prefs = await read('../src/delegation_preferences.rs');
  assert.match(prefs, /#\[cfg\(test\)\]\s+fn load_snapshot\(/);
  assert.match(prefs, /#\[cfg\(test\)\]\s+pub\(super\) const FILE:/);
});

test('D-07 turn admission does not start Host or consume its persisted grants', async () => {
  const read = path => readFile(new URL('../src/' + path, import.meta.url), 'utf8');
  const main = await read('conversation.rs');
  const children = (await read('child_turns.rs')).split('fn deliver(')[1];
  for (const code of [main, children]) {
    assert.match(code, /TurnCatalog::read/);
    assert.doesNotMatch(code, /wait_for_catalog|stock_candidate|resolve_root_preset\(|source\.connect\(/);
  }
  assert.doesNotMatch(await read('session_plugins.rs'), /turn_tool_host/);
  const admission = (await read('delegation_preferences/live.rs')).split('#[cfg(test)]')[0];
  assert.doesNotMatch(admission, /stock_turn|load_snapshot|desktop-subagents|wait_for_catalog/);
  const inspect = await read('../../plugin-host/src/desktop-turn.mjs');
  assert.doesNotMatch(inspect, /new Context|\.plugin\(|\.loader\.|eval\(|bootProfile/);
});

test('D-07 schedule recovery cannot start or restart Desktop Host for a custom profile', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const plugins = await read('../src/session_plugins.rs');
  const recovery = plugins.slice(plugins.indexOf('fn schedule_archive_host('), plugins.indexOf('fn is_schedule_window('));
  assert.match(recovery, /Scheduler::start/);
  assert.doesNotMatch(recovery, /turn_tool_host|desktop_host|stock_turn::/);
  assert.doesNotMatch(await read('../src/sidebar_webview.rs'), /dshr\.sidebar\.schedule/);
  assert.doesNotMatch(await read('../src/sidebar_host.rs'), /previous_scheduler|starting_schedules/);
  assert.doesNotMatch(await read('../src/session_schedule.rs'), /desktop_host_connection|ensure_desktop_host/);
  for (const path of ['desktop-profile.mjs', 'desktop-schedule.mjs', 'desktop-services.json']) {
    assert.doesNotMatch(await read('../../plugin-host/src/' + path), /preset-standard|['"]standard['"]/);
  }
});

test('D-07 the desktop loader cannot boot an application or choose provider packages', async () => {
  const read = name => readFile(new URL('../../plugin-host/src/' + name, import.meta.url), 'utf8');
  const source = (await read('desktop_shared.rs')).split('const SOURCE:')[1].split(');')[0];
  const files = [...source.matchAll(/include_str!\("([^"]+)"\)/g)].map(match => match[1]);
  assert.ok(files.includes('profile-runtime.mjs'));
  assert.ok(!files.includes('profile-boot.mjs'));
  for (const path of files) {
    assert.doesNotMatch(await read(path), /new\s+(?:\w+\.)?Context\s*\(|cordis-plugin-loader|root\.loader|RegistryService/, path);
    assert.doesNotMatch(await read(path), /boot\.boot\(|mountRootInclude|bootProfile\(|dsh-desktop-host|dsh-cmdline/, path);
  }
  for (const path of ['desktop_mcp.rs', 'desktop_schedule.rs']) {
    assert.doesNotMatch(await read(path), /Registration::|@deepseek-ai\/|\.loader\./, path);
  }
  const manifest = JSON.parse(await read('desktop-services.json'));
  for (const { name } of manifest) {
    assert.doesNotMatch(name, /\/dsh-(?:agent|agent-loop|session|session-persistence-.*|session-controller|desktop-host|webserver|web-startup)$/);
  }
});

test('D-07 backend executors use call frames without a second Cordis root', async () => {
  const src = new URL('../../plugin-host/src/', import.meta.url);
  const read = file => readFile(new URL(file, src), 'utf8');
  for (const file of await readdir(src)) {
    if (file.endsWith('.mjs')) {
      assert.doesNotMatch(await read(file), /new\s+(?:\w+\.)?Context\s*\(|new\s+(?:\w+\.)?RegistryService\s*\(/, file);
    }
  }
  for (const name of ['attachments', 'desktop_shared', 'executor', 'human_commands',
    'instructions', 'model', 'persistence', 'session_query']) {
    const source = await read(name + '.rs');
    const files = [...source.matchAll(/include_str!\("([^"]+\.mjs)"\)/g)].map(match => match[1]);
    assert.equal(files.filter(file => file === 'call-frame.mjs').length, 1, name);
    for (const file of files) {
      assert.doesNotMatch(await read(file), /boot\.boot\(|bootProfile\(|cordis-plugin-loader|dsh-desktop-host/, file);
    }
  }
});

test('embedded projection reads have no Host connection or network capability', async () => {
  for (const file of ['../src/react_embedded.rs', 'react-libnode-cordis.mjs', 'react-session-projections.mjs']) {
    const source = await readFile(new URL(file, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /dshrStream|TcpStream|WebSocket|tungstenite|cookie|session\/control/i, file);
  }
  for (const file of ['../src/session_cordis.rs', '../src/react_tool_cards.rs', 'react-cordis.mjs']) {
    const source = await readFile(new URL(file, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /projection_?connection/i, file);
  }
});

test('D-07 profile edits stay in Core without a supervisor or a client writer', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const core = await read('../../agent-core/src/desktop_profile.rs');
  const client = await read('../src/profile_services.rs');
  const metadata = await read('../../plugin-host/src/desktop-metadata.mjs');
  for (const code of [core, client, metadata]) {
    assert.doesNotMatch(code, /dsh-desktop-host|authenticated_host|SidebarHost|Host::attach|child_process|Command::new|boot\.boot\(/);
  }
  assert.doesNotMatch(client, /fs::write|\.persist\(|\.write_all\(/);
  assert.match(core, /validate_activation\([^]*?self\.inputs\.publish\(/);
  assert.doesNotMatch(metadata, /callFrame\(|\.run\(|import\(/);
  const registrations = await read('../../plugin-host/src/desktop_profile.rs');
  assert.match(registrations, /graph\.inventory\(home\)[^]*?\.mount\(&profile\.plan\)[^]*?profile\.close\(\)/);
  assert.match(metadata, /profileContext\.patchPath = join\(scratch,[^]*?method: 'setPluginEnabled'/);
});

test('dynamic desktop clients cannot attach a second session or start the legacy supervisor', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const entry = (await read('../src/session_cordis.rs')).split('impl Conversation {').at(-1);
  assert.match(entry, /services\s*\.acquire/);
  const registry = await read('../../agent-core/src/desktop_profile/services.rs');
  assert.match(registry, /try_service::<DesktopRegistry>/);
  assert.match(registry, /remote\.close\(\)\.await/);
  for (const view of [entry, await read('../src/profile_services.rs')]) {
    assert.doesNotMatch(view, /ProfilePlan::desktop_builtins|DesktopRemote::open|fn extensions\(/);
  }
  for (const code of [entry, await read('../src/profile_services.rs'), await read('../src/session_plugins.rs')]) {
    assert.doesNotMatch(code, /selected_session_host|desktop_host_connection/);
  }
  for (const code of [entry, await read('../src/profile_services.rs'), await read('../../plugin-host/src/desktop-remote.mjs')]) {
    assert.doesNotMatch(code, /authenticated_host|ensure_(desktop|session)_host|SidebarHost|Host::attach|\.spawn\(\)|new Context/);
  }
});

test('D-07 plugin navigation cannot start or borrow the residual CEF host', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const routes = await read('../src/session_plugins.rs');
  const menu = routes.slice(routes.indexOf('fn open_plugins('), routes.indexOf('fn open_embedded_sidebar('));
  assert.match(menu, /self\.open_main_panel\(page, None, cx\);/);
  assert.doesNotMatch(menu, /ensure_desktop_host|\.open_settings\(/);
  assert.doesNotMatch(await read('../src/sidebar_webview.rs'), /PluginsPage::Settings|settings-ready|settings-closed/);
  assert.doesNotMatch(menu, /self\.desktop_host\b|\.open_page\(/);
  assert.doesNotMatch(await read('../src/sidebar_webview.rs'), /fn open_page\(|PluginsPage::Manager/);
  assert.doesNotMatch(await read('sidebar-client.js'), /pluginNavigation|data-dshr-plugin-manager|mountSharedClientRoutes/);
  assert.doesNotMatch(await read('../src/sidebar_host.rs'), /compat\/(?:client|sidebar-preview)\.js/);
});

test('D-07 settings schema inspection cannot start services or write a live profile', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const schema = await read('../../plugin-host/src/desktop-settings.mjs');
  assert.match(schema, /redactSecrets\(form,/);
  assert.match(schema, /selectEntries\(entries, grants\)/);
  for (const file of [schema, await read('../../plugin-host/src/desktop-remote.mjs')]) {
    assert.doesNotMatch(file, /\.plugin\(|\.mount\(|\.apply\(|callFrame\(|bootProfile\(|\.writeFile|\.rename\(|child_process/);
  }
  const core = await read('../../agent-core/src/desktop_profile/settings.rs');
  assert.match(core, /section\["revision"\]\.as_u64\(\) != Some\(revision\)/);
  assert.match(core, /self\.inputs\.check\(\)\?;[^]*publish_settings\(/);
});

test('embedded UTF-8 cases match the Node reference', async () => {
  const { runInNewContext } = await import('node:vm');
  const source = await readFile(new URL('./utf8-cases.js', import.meta.url), 'utf8');
  const values = runInNewContext(source, { TextEncoder, TextDecoder });
  assert.deepEqual([...values], [...Array(14).fill('中🙂文'), '�', '中🙂文', '\uFEFF中🙂文', 'TypeError', '中🙂文']);
});

test('concurrent and nested tool owners audit only their own requests', async t => {
  const original = globalThis.fetch;
  t.after(() => { globalThis.fetch = original; });
  const sent = [];
  globalThis.fetch = async url => sent.push(url);
  const { withFetchAudit } = await import('../../plugin-host/src/fetch-audit.mjs');
  const checked = [];
  const audit = owner => async url => {
    checked.push([owner, url]);
    if (url === 'blocked') throw Error('denied');
  };
  await Promise.all(['A', 'B'].map(owner => withFetchAudit(audit(owner), async () => {
    await Promise.resolve();
    await fetch(owner);
    await withFetchAudit(audit('inner'), () => fetch('inner'));
    await fetch(owner);
  })));
  await assert.rejects(withFetchAudit(audit('A'), () => fetch('blocked')), /denied/);
  await fetch('unscoped');
  assert.deepEqual(checked.slice(0, 6), sent.slice(0, 6).map(url => [url, url]));
  assert.deepEqual(sent.sort(), ['A', 'A', 'B', 'B', 'inner', 'inner', 'unscoped']);
  assert.deepEqual(checked.slice(6), [['A', 'blocked']]);
});

test('approved calls retain the provider receiver and cannot widen a Core snapshot', async () => {
  const { grantedPort } = await import('../../plugin-host/src/approved-tool.mjs');
  const service = {
    ctx: { private: true },
    count: 0,
    read() { return this.ctx.private; },
    resolve({ mode }) { this.count++; return { mode }; },
    hidden() { throw Error('ungranted'); },
  };
  const port = grantedPort(service, {
    methods: ['read'], snapshot: { resolve: [{ mode: 'read-only' }] },
  });
  assert.equal(port.read.call({}), true);
  assert.equal(port.ctx, undefined);
  assert.equal(port.hidden, undefined);
  assert.equal(Object.getPrototypeOf(port), null);
  assert.equal(port.resolve({ mode: 'danger-full-access' }).mode, 'read-only');
  assert.throws(() => { port.resolve().mode = 'danger-full-access'; }, TypeError);
  assert.equal(service.count, 1);
  assert.throws(() => grantedPort(service, { methods: ['missing'] }));
  assert.throws(() => grantedPort(service, { methods: ['read', 'read'] }));
  const admin = await readFile(new URL('../../plugin-host/src/settings.mjs', import.meta.url), 'utf8');
  assert.doesNotMatch(admin, /original\.apply|danger-full-access|tools:\s*\{\s*register/);
});

test('0.3 mounted UI clients resolve all imported ui-primitives symbols', async t => {
  const { existsSync } = await import('node:fs');
  const { dirname, join } = await import('node:path');
  const cryptoMod = await import('node:crypto');
  const timersPromisesMod = await import('node:timers/promises');
  const vm = await import('node:vm');
  const { inspectDesktopArchive } = await import('../../../tools/dsh/desktop-asar.mjs');

  const exe = process.env.DSHR_DESKTOP_DSH || new URL('../../../target/debug/dsh-0.3.0-rc.5/DeepSeek Harness.exe', import.meta.url);
  const asarPath = typeof exe === 'string'
    ? join(dirname(exe), 'resources', 'app.asar')
    : new URL('./resources/app.asar', exe);
  if (!existsSync(asarPath)) return t.skip('0.3.0-rc.5 app.asar not staged');

  const bundle = await readFile(new URL('./react-libnode.bundle.cjs', import.meta.url), 'utf8');
  const asarBytes = path => inspectDesktopArchive(asarPath, archive => archive.readBytes(path));
  let primitives;
  const timers = [];
  const sandbox = {
    require: id => {
      if (id === 'node:crypto') return cryptoMod;
      if (id === 'node:timers/promises') return timersPromisesMod;
      if (id === 'node:vm') return vm;
      throw new Error('blocked module ' + id);
    },
    module: { exports: {} },
    exports: {},
    Buffer,
    TextEncoder,
    TextDecoder,
    URL,
    URLSearchParams,
    performance,
    setTimeout: (...args) => { const h = setTimeout(...args); h.unref?.(); timers.push(h); return h; },
    clearTimeout,
    setInterval: (...args) => { const h = setInterval(...args); h.unref?.(); timers.push(h); return h; },
    clearInterval,
    setImmediate,
    clearImmediate,
    queueMicrotask,
    AbortController,
    AbortSignal,
    EventTarget,
    structuredClone,
    console,
    __dshrNativeRead: path => asarBytes(path).toString('utf8'),
    __dshrNativeAsset: path => asarBytes(path).toString('base64'),
    __dshrNativeEmit: () => {},
    __dshrNativeLog: () => {},
    dshrCapture: value => { primitives ??= new Set(Object.keys(value)); },
  };
  sandbox.globalThis = sandbox;
  const patched = bundle.replace(
    /"@deepseek-ai\/dsh-client-ui-primitives":\{\.\.\.([\w$]+),\.\.\.([\w$]+)\}/,
    (_, base, overrides) => `"@deepseek-ai/dsh-client-ui-primitives":(dshrCapture(${base}),{...${base},...${overrides}})`,
  );
  assert.notEqual(patched, bundle, 'expected ui-primitives binding in react-libnode.bundle.cjs');
  try {
    vm.runInContext(patched, vm.createContext(sandbox));
    sandbox.__dshrDispatch(1, JSON.stringify({ op: 'open', mode: 'workspace' }));
  } finally {
    for (const h of timers) { clearTimeout(h); clearInterval(h); }
  }
  assert(primitives?.size > 200, 'captured host.primitives');

  // Mounted 0.3 clients plus per-surface components/globals overrides declared in compat/*.mjs.
  // Entries with separate slot rendering (e.g. brand-official sidebar mark, chat fences) list only
  // the primitives rendered by their mounted slot.
  const mounted = new Map([
    ['ui-approval', []],
    ['ui-chat', ['FenceCodeBlock', 'FenceMathBlock']],
    ['ui-context-menu', ['MENU_TRANSITION_MS']],
    ['ui-conversation', []],
    ['ui-deliverables', ['PathLabel']],
    ['ui-dockkit', []],
    ['ui-input-trigger', []],
    ['ui-jobs', []],
    ['ui-model-selection', []],
    ['ui-permission-presets', []],
    ['ui-plan', ['extractMarkdownPlainText']],
    ['ui-plugin-manager', []],
    ['ui-reference', ['DropZone']],
    ['ui-schedule', ['PathLabel']],
    ['ui-session-panel', ['useRowDragPreview']],
    ['ui-settings-account', []],
    ['ui-settings-general', ['ConnectionIndicator', 'useModalLayer']],
    ['ui-settings-models', ['AnimatedRows', 'useRowDragPreview']],
    ['ui-settings-session-log', []],
    ['ui-agent-preset', []],
    ['ui-shortcuts', []],
    ['ui-sidebar', ['isDarwinDesktop', 'useModalLayer']],
    ['ui-subagent', ['DropZone']],
    ['ui-tool', ['DiffBlock', 'diffTotals']],
    ['ui-trajectory', ['JsonTree', 'extractMarkdownPlainText']],
    ['ui-user-questions', ['extractMarkdownPlainText']],
    ['ui-workspace', ['AnimatedRows', 'MarqueeText', 'useHoverMarquee', 'useRowDragPreview']],
  ]);

  inspectDesktopArchive(asarPath, asar => {
    const version = asar.readJson('package.json').version;
    if (version !== '0.3.0-rc.5') return t.skip(`expected 0.3.0-rc.5 archive, got ${version}`);
    const missing = [];
    for (const [id, extra] of mounted) {
      const path = `dsh/node_modules/@deepseek-ai/dsh-client-${id}/lib/client.js`;
      assert(asar.entry(path), `missing client entry ${path}`);
      const text = asar.readText(path);
      const available = new Set([...primitives, ...extra]);
      const imports = [...text.matchAll(/(?:let|var|const)\s+([\w$]+)\s*=\s*require\(["']@deepseek-ai\/dsh-client-ui-primitives(?:\/client)?["']\)/g)];
      for (const match of imports) {
        const re = new RegExp(match[1].replace(/\$/g, '\\$') + '\\.([\\w$]+)', 'g');
        for (const hit of text.matchAll(re)) {
          if (!available.has(hit[1])) missing.push(`${id}.${hit[1]}`);
        }
      }
    }
    assert.deepEqual([...new Set(missing)], []);
  });
});

test('D-07 embedded libnode UI runtime disables inspector, native addons, and global paths', async () => {
  const bridge = await readFile(new URL('../../embedded-node/src/bridge.cpp', import.meta.url), 'utf8');
  for (const flag of [
    'kNoCreateInspector',
    'kNoStartDebugSignalHandler',
    'kNoNativeAddons',
    'kNoGlobalSearchPaths',
    'kHideConsoleWindows',
  ]) {
    assert.ok(bridge.includes(flag), `bridge.cpp missing EnvironmentFlags::${flag}`);
  }
  const desktopToml = await readFile(new URL('../Cargo.toml', import.meta.url), 'utf8');
  assert.doesNotMatch(desktopToml, /\brquickjs\b/, 'desktop Cargo.toml must not depend on rquickjs');
});

test('D-07 backend plugin host reuses embedded libnode worker and ASAR VFS', async () => {
  const executor = await readFile(new URL('../../plugin-host/src/executor.rs', import.meta.url), 'utf8');
  assert.match(executor, /pub fn register_embedded_node_worker\(/);
  assert.match(executor, /"--internal-node-worker"/);
  assert.match(executor, /include_str!\("asar-vfs\.mjs"\)/);
  const main = await readFile(new URL('../src/main.rs', import.meta.url), 'utf8');
  assert.match(main, /dshr_plugin_host::register_embedded_node_worker\(/);
  const metadata = await readFile(new URL('../../plugin-host/src/desktop-metadata.mjs', import.meta.url), 'utf8');
  assert.match(metadata, /globalThis\.__dshrEmbeddedNodeWorker/);
  assert.match(metadata, /'--internal-node-worker'/);
});

test('D-07 external sidebar browser uses system WebView2 with zero bundled CEF and no JS bridge', async () => {
  const desktopToml = await readFile(new URL('../Cargo.toml', import.meta.url), 'utf8');
  assert.doesNotMatch(desktopToml, /\bkurogane\b|\btanso\b/, 'desktop Cargo.toml must not depend on kurogane/tanso');
  assert.match(desktopToml, /\bwebview2-com\b/, 'desktop Cargo.toml must use webview2-com');
  const main = await readFile(new URL('../src/main.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(main, /dispatch_helper|--libnode-cef-probe|libnode_cef_probe/);
  const browser = await readFile(new URL('../src/sidebar_browser.rs', import.meta.url), 'utf8');
  for (const required of [
    'external(&parsed)',
    'SetCancel(true)',
    'SetHandled(true)',
    'COREWEBVIEW2_PERMISSION_STATE_DENY',
  ]) {
    assert.ok(browser.includes(required), `sidebar_browser.rs missing ${required}`);
  }
  assert.doesNotMatch(browser, /AddHostObjectToScript|add_WebMessageReceived|ExecuteScript/);
});

test('0.3 mounted UI clients resolve required DOM Element, document, and window APIs', async t => {
  const controls = await readFile(new URL('./react-controls.mjs', import.meta.url), 'utf8');
  const host = await readFile(new URL('./react-host.mjs', import.meta.url), 'utf8');

  const requiredElementMethods = [
    'append', 'appendChild', 'prepend', 'before', 'after', 'remove', 'removeChild',
    'insertBefore', 'replaceWith', 'replaceChildren', 'cloneNode', 'compareDocumentPosition',
    'closest', 'contains', 'matches', 'querySelector', 'querySelectorAll',
    'getBoundingClientRect', 'getClientRects', 'scrollIntoView', 'scrollBy', 'scrollTo',
    'focus', 'blur', 'click', 'getAttribute', 'setAttribute', 'removeAttribute',
    'hasAttribute', 'toggleAttribute', 'addEventListener', 'removeEventListener',
    'dispatchEvent', 'setPointerCapture', 'releasePointerCapture', 'hasPointerCapture',
    'getAnimations', 'animate',
  ];
  for (const method of requiredElementMethods) {
    assert.match(controls, new RegExp(`\\b${method}\\s*\\(`), `react-controls.mjs missing Element.${method}()`);
  }

  assert.match(host, /\bclass ErrorBoundary extends React\.Component\b/, 'react-host.mjs must define React ErrorBoundary');
  assert.match(host, /\bErrorBoundary,/, 'react-host.mjs must expose ErrorBoundary on host');
  assert.match(host, /\[DSHR UI event error\]/, 'react-host.mjs dispatch must isolate event errors');
  assert.doesNotMatch(host, /Unsupported DOM element/, 'document.createElement must not throw on valid DOM tags');

  const { join, dirname } = await import('node:path');
  const executable = process.env.DSHR_DESKTOP_DSH || join(process.env.LOCALAPPDATA, 'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe');
  const asarPath = join(dirname(executable), 'resources', 'app.asar');
  const { existsSync } = await import('node:fs');
  if (!existsSync(asarPath)) return t.skip('no desktop archive found');

  const { inspectDesktopArchive } = await import('../../../tools/dsh/desktop-asar.mjs');
  const packages = [
    'ui-approval', 'ui-chat', 'ui-context-menu', 'ui-conversation', 'ui-deliverables',
    'ui-dockkit', 'ui-input-trigger', 'ui-jobs', 'ui-model-selection', 'ui-permission-presets',
    'ui-plan', 'ui-plugin-manager', 'ui-reference', 'ui-schedule', 'ui-session-panel',
    'ui-settings-account', 'ui-settings-general', 'ui-settings-models', 'ui-settings-session-log',
    'ui-agent-preset', 'ui-shortcuts', 'ui-sidebar', 'ui-sidebar-browser', 'ui-sidebar-files',
    'ui-sidebar-right', 'ui-sidebar-terminal', 'ui-subagent', 'ui-tool', 'ui-trajectory',
    'ui-user-questions', 'ui-workspace',
  ];
  const combined = controls + '\n' + host;
  inspectDesktopArchive(asarPath, asar => {
    const version = asar.readJson('package.json').version;
    if (version !== '0.3.0-rc.5') return t.skip(`expected 0.3.0-rc.5 archive, got ${version}`);
    const missing = [];
    for (const id of packages) {
      const path = `dsh/node_modules/@deepseek-ai/dsh-client-${id}/lib/client.js`;
      if (!asar.entry(path)) continue;
      const src = asar.readText(path);
      for (const method of requiredElementMethods) {
        if (new RegExp(`\\.${method}\\s*\\(`).test(src) && !new RegExp(`\\b${method}\\s*[:(]`).test(combined)) {
          missing.push(`${id}.${method}()`);
        }
      }
    }
    assert.deepEqual([...new Set(missing)], []);
  });
});
