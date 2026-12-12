import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { setImmediate } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';

const release = '0.2.2-rc.5';
const require = createRequire(resolve(process.argv[1], 'package.json'));
if (require('@deepseek-ai/dsh/package.json').version !== release) throw Error(`dsh requires ${release}`);
const cordis = require('@deepseek-ai/cordis/package.json').version;
if (cordis !== '4.1.0') throw Error('Cordis requires 4.1.0');

globalThis.console = new Console(process.stderr);
const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const packages = new Map();
function loadDsh(name) {
  if (!packages.has(name)) {
    if (require(`@deepseek-ai/${name}/package.json`).version !== release) throw Error(`${name} requires ${release}`);
    packages.set(name, load(name));
  }
  return packages.get(name);
}
// Keep optional adapters out of the Windows command line that starts Node.
const loadAdapter = source => import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
const { Context } = await load('cordis');
const providers = new Map([['sessions', 'dsh-session'], ['sessionProjections', 'dsh-session-projection'], ['agents', 'dsh-agent']]);
const toolPackages = new Map([
  ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'], ['tool-executor-native', 'dsh-tool-executor-native'],
  ['timeout-policy', 'dsh-tool-call-timeout-policy'], ['tool-todo', 'dsh-tool-todo'],
]);
const context = new Context();
const loaded = new Map();
let mounted;
let tools;
let fileTools;
let skillTools;
let shell;
let mcp;
let web;
let team;
let office;
let workspaceChanges;
let activations = 0;
let sequence = 0;

function state() {
  const hooks = context.events._hooks['llm/stream'] ?? [];
  return { titleActive: Boolean(context.get('sessionTitle')), hooks: hooks.length, activations,
    toolPlugins: tools?.ids ?? [], toolNames: context.get('tools')?.definitions().map(tool => tool.name) ?? [] };
}

function service(generation) {
  if (!mounted || mounted.generation !== generation) throw Error('stale session-title generation');
  const title = context.get('sessionTitle');
  if (!title) throw Error('session-title is inactive');
  return title;
}

async function onSnapshot({ header, events }, operation, host = context) {
  const { type, ...meta } = header;
  if (type !== 'session' || meta.version !== 4) throw Error('expected a v4 session snapshot');
  const cut = meta.isSeeded ? events.findLastIndex((event) => event.type === 'session/end-seed' && event.data.inherited === true) : 0;
  if (cut < 0) throw Error('seeded snapshot has no inherited boundary');
  const length = events.length;
  const { SessionLogOffset } = await loadDsh('dsh-session');
  const session = host.sessions.prepare(meta.id, { meta, seed: events, inheritedEventCount: SessionLogOffset(cut), eventState: 'detached' });
  const detach = host.sessions.enter(session);
  try {
    host.sessions.announce(session);
    // Session.fromRestore can append a local resume boundary. It belongs to the
    // short-lived JS view. Events from the requested operation can be committed to Rust's log.
    if (session.seq !== length) {
      const boundary = session.eventAt(length);
      if (session.seq !== length + 1 || boundary?.type !== 'session/end-seed' || Object.keys(boundary.data).length !== 0) {
        throw Error('unexpected event while attaching the session snapshot');
      }
    }
    return await operation(session, length);
  } finally {
    detach();
  }
}

function installSessionRoute(session, startSeq, generation, callHost, host = context) {
  let boundary = session.seq - startSeq;
  let next = startSeq;
  let pending = [];
  let issue;
  let draining;
  const offEvent = host.on('session/event', (origin, event) => {
    if (origin !== session) return;
    if (event.seq !== next + boundary + pending.length) {
      issue ??= new Error('noncontiguous live JS session events');
      return;
    }
    pending.push({ ...event, seq: event.seq - boundary });
  });
  async function flush() {
    do {
      if (issue) throw issue;
      const events = pending.slice();
      const receipt = await callHost('session/flush', { session: session.id, generation, startSeq: next, events });
      if (receipt.nextSeq !== next + events.length) throw Error('host did not confirm the session flush cursor');
      pending.splice(0, events.length);
      next = receipt.nextSeq;
    } while (pending.length > 0 || issue);
  }
  function startDrain(operation) {
    draining = operation().finally(() => { draining = undefined; });
    return draining;
  }
  const offFlush = host.on('session/flush', (origin) => {
    if (origin === session) return draining ?? startDrain(flush);
  });
  return {
    durableSeq: () => next,
    expectedSeq: () => session.seq - boundary,
    async withHostEvents(operation) {
      while (draining) await draining;
      return startDrain(async () => {
        if (pending.length || issue) await flush();
        const receipt = await operation(next);
        const added = receipt.nextSeq - next;
        if (!Number.isSafeInteger(added) || added < 0) throw Error('invalid host event cursor');
        // The local snapshot omits Rust-owned events. Move queued JS events past them.
        boundary -= added;
        next = receipt.nextSeq;
        for (const event of pending) event.seq += added;
        if (pending.length || issue) await flush();
        return receipt;
      });
    },
    async dispose() {
      await offFlush();
      await offEvent();
    },
  };
}

async function disposeFibers(fibers) {
  const errors = [];
  for (const fiber of [...fibers].reverse()) {
    try { await fiber.dispose(); } catch (error) { errors.push(error); }
  }
  if (errors.length) throw errors[0];
}

async function loadDependencies(services) {
  const imports = await Promise.all(services.map(async (service) => {
    const name = providers.get(service);
    if (!name) throw Error('unknown DSH dependency');
    if (loaded.has(service)) return null;
    const { default: plugin } = await loadDsh(name);
    return { service, plugin };
  }));
  for (const entry of imports) {
    if (entry === null || loaded.has(entry.service)) continue;
    const fiber = context.plugin(entry.plugin);
    try {
      await fiber;
      if (context.get(entry.service) === undefined) throw Error(`dependency ${entry.service} did not publish`);
      loaded.set(entry.service, fiber);
    } catch (error) {
      await fiber.dispose();
      throw error;
    }
  }
}

async function mountTools(mounts) {
  if (tools) throw Error('tool chain is already mounted');
  const fibers = [];
  try {
    for (const { id, config } of mounts) {
      const name = toolPackages.get(id);
      if (!name) throw Error(`unknown tool plugin ${id}`);
      try {
        const module = await loadDsh(name);
        const plugin = module.default ?? module;
        const missing = (plugin.inject ?? []).filter(service => context.get(service) === undefined);
        if (missing.length) throw Error(`missing services: ${missing.join(', ')}`);
        const fiber = context.plugin(plugin, config ?? undefined);
        fibers.push(fiber);
        await fiber;
      } catch (error) {
        throw Error(`tool plugin ${id} (@deepseek-ai/${name}): ${error.message}`, { cause: error });
      }
    }
    const { schemas } = context.tools.selectExecutor().describe(context.tools.definitions());
    if (schemas.length !== 1 || schemas[0].name !== 'todo_write') throw Error('unexpected tool registration');
    tools = { fibers, ids: mounts.map(mount => mount.id), generation: ++sequence };
    return { generation: sequence, schema: schemas[0] };
  } catch (error) {
    await disposeFibers(fibers);
    throw error;
  }
}

async function executeTodo(args, callHost) {
  const started = args.benchmark ? performance.now() : undefined;
  if (!tools || tools.generation !== args.generation) throw Error('stale tool chain generation');
  const cached = tools.session;
  tools.session = undefined;
  const { session: id, header, fromSeq, events } = args;
  if (!Number.isSafeInteger(fromSeq) || fromSeq < 0 || !Array.isArray(events)) throw Error('invalid tool session update');
  const view = header ? { header, events: [] } : cached;
  if (!view || view.header.id !== id || view.events.length !== fromSeq) throw Error('tool session cursor does not match the worker');
  for (const [offset, event] of events.entries()) {
    if (event?.seq !== fromSeq + offset) throw Error('noncontiguous tool session update');
    view.events.push(event);
  }
  const entered = args.benchmark ? performance.now() : undefined;
  const receipt = await onSnapshot(view, async (session, start) => {
    const restored = args.benchmark ? performance.now() : undefined;
    const boundary = session.seq;
    const route = installSessionRoute(session, start, args.generation, callHost);
    try {
      const result = await context.tools.execute({
        agent: { id: session.id, session }, signal: new AbortController().signal,
        calls: [{ type: 'tool-call', id: args.callId, name: 'todo_write', arguments: args.arguments }],
      });
      const executed = args.benchmark ? performance.now() : undefined;
      const [settled] = result.results;
      if (result.results.length !== 1 || settled.callId !== args.callId || result.concluded || result.additionalContexts.length) {
        throw Error('tool result does not match the dispatched call');
      }
      const writes = !settled.result.isError;
      if (session.seq - boundary !== Number(writes)) throw Error('unexpected todo event count');
      const nextSeq = start + Number(writes);
      if (!await context.sessions.flush(session) || route.durableSeq() !== nextSeq) {
        throw Error('todo flush did not account for all events');
      }
      if (writes) view.events.push({ ...session.eventAt(boundary), seq: start });
      return { ...settled, nextSeq, ...(args.benchmark && { benchmark: {
        historyIngestMs: entered - started, historyRestoreMs: restored - entered,
        toolMs: executed - restored, flushMs: performance.now() - executed,
      } }) };
    } finally {
      await route.dispose();
    }
  });
  tools.session = view;
  if (args.benchmark) receipt.benchmark.totalMs = performance.now() - started;
  return receipt;
}

async function handle(operation, args, callHost) {
  switch (operation) {
    case 'hello':
      if (args?.services) await loadDependencies(args.services);
      return { dsh: release, cordis };
    case 'status': return state();
    case 'load':
      await loadDependencies([args.service]);
      return state();
    case 'load-dependencies':
      await loadDependencies(args.services);
      return state();
    case 'unload': {
      const fiber = loaded.get(args.service);
      if (fiber) {
        await fiber.dispose();
        loaded.delete(args.service);
      }
      return state();
    }
    case 'activate': {
      if (mounted) throw Error('session-title is already mounted');
      const { default: Title } = await loadDsh('dsh-session-title');
      if (!Title.inject.every((name) => context.get(name) !== undefined)) throw Error('unsatisfied DSH dependency');
      const fiber = context.plugin(Title, args.config);
      try {
        await fiber;
        if (context.get('sessionTitle') === undefined) throw Error('session-title did not publish');
        mounted = { fiber, generation: ++sequence };
        activations += 1;
        return { generation: sequence, ...state() };
      } catch (error) {
        await fiber.dispose();
        throw error;
      }
    }
    case 'deactivate': {
      if (mounted?.generation === args.generation) {
        await mounted.fiber.dispose();
        mounted = undefined;
      }
      return state();
    }
    case 'title': {
      const title = service(args.generation);
      return onSnapshot(args, async (session, length) => {
        if (args.change === undefined) return { title: title.get(session) ?? null };
        const before = session.seq;
        const route = installSessionRoute(session, length, args.generation, callHost);
        try {
          let result;
          try {
            if (args.provider) {
              const { withTitleProvider } = await import(`data:text/javascript;base64,${Buffer.from(args.provider.adapter).toString('base64')}`);
              result = await withTitleProvider(context, loadDsh, session, args.provider, disposeFibers, () => title.refresh(session));
            } else {
              result = args.change.refresh === true ? await title.refresh(session) : title.rename(session, args.change.rename);
            }
          } finally {
            if (!await context.sessions.flush(session)) throw Error('no durability listener accepted the session flush');
          }
          if (route.durableSeq() !== session.seq - (before - length)) throw Error('session flush did not account for every JS event');
          if (result === undefined) return { title: null };
          const eventSeq = result.eventSeq >= before ? result.eventSeq - (before - length) : result.eventSeq;
          return { title: { ...result, eventSeq } };
        } finally {
          await route.dispose();
        }
      });
    }
    case 'probe-title': {
      const title = service(args.generation);
      const { createUserMessage } = await loadDsh('dsh-llm');
      const session = context.sessions.prepare(`probe-${++sequence}`);
      const detach = context.sessions.enter(session);
      try {
        context.sessions.announce(session);
        session.append('user/message', createUserMessage({ content: [{ type: 'text', text: args.prompt }],
          source: { kind: 'user' } }), { surfaceOp: 'append' });
        await setImmediate();
        const value = title.get(session) ?? null;
        const stream = { async *[Symbol.asyncIterator]() {} };
        let nextCalls = 0;
        const returned = context.waterfall('llm/stream', {}, () => { nextCalls += 1; return stream; });
        let requiresLiveObject = false;
        try { title.rename({ id: session.id }, 'lookalike'); } catch (error) { requiresLiveObject = /not live/.test(String(error)); }
        return { value, nextCalls, sameStream: returned === stream, requiresLiveObject, ...state() };
      } finally {
        detach();
      }
    }
    case 'tools/activate': return mountTools(args.mounts);
    case 'tools/execute': return executeTodo(args, callHost);
    case 'workspace-changes/start': {
      if (workspaceChanges) throw Error('Workspace recording is already active');
      const { openWorkspaceChanges } = await loadAdapter(args.adapter);
      const scope = new Context();
      try {
        workspaceChanges = await openWorkspaceChanges(scope, loadDsh, args.settings);
      } catch (error) {
        await scope.fiber.dispose();
        throw error;
      }
      return null;
    }
    case 'workspace-changes/capture': {
      if (!workspaceChanges) throw Error('Workspace recording is inactive');
      await workspaceChanges.capture(args.path);
      return null;
    }
    case 'workspace-changes/finish': {
      if (!workspaceChanges) throw Error('Workspace recording is inactive');
      const recorder = workspaceChanges;
      workspaceChanges = undefined;
      return recorder.finish(args);
    }
    case 'workspace-changes/close': {
      const recorder = workspaceChanges;
      workspaceChanges = undefined;
      await recorder?.dispose();
      return null;
    }
    case 'tools/deactivate': {
      if (tools?.generation === args.generation) {
        const { fibers } = tools;
        tools = undefined;
        await disposeFibers(fibers);
      }
      return state();
    }
    case 'team/open': {
      if (team) throw Error('Team tools are already active');
      const started = args.benchmark ? performance.now() : undefined;
      const { createTeamHandlers } = await loadAdapter(args.adapter);
      const workflow = args.workflow ? (await loadAdapter(args.workflow)).createWorkflowActivation : undefined;
      const files = args.files ? (await loadAdapter(args.files)).createFileToolHandlers(new Context(), loadDsh) : undefined;
      const handlers = createTeamHandlers(new Context(), loadDsh, onSnapshot, installSessionRoute, workflow, files);
      try {
        const ready = args.benchmark ? performance.now() : undefined;
        const benchmark = await handlers.open(args.settings, args.benchmark);
        team = { handlers, generation: ++sequence };
        return { generation: sequence, ...(benchmark && { benchmark: {
          adaptersMs: ready - started, ...benchmark, totalMs: performance.now() - started,
        } }) };
      } catch (error) {
        await handlers.dispose();
        throw error;
      }
    }
    case 'team/describe':
    case 'team/execute': {
      if (!team || team.generation !== args.generation) throw Error('stale Team tool generation');
      return operation === 'team/describe' ? team.handlers.describe(args, callHost) : team.handlers.execute(args, callHost);
    }
    case 'team/close': {
      if (!team || team.generation !== args.generation) throw Error('stale Team tool generation');
      const { handlers } = team;
      team = undefined;
      await handlers.dispose();
      return null;
    }
    case 'fs/activate': {
      if (!fileTools) {
        const { createFileToolHandlers } = await loadAdapter(args.adapter);
        fileTools = createFileToolHandlers(new Context(), loadDsh);
      }
      return fileTools.handle(operation, args.settings, callHost);
    }
    case 'fs/execute':
    case 'fs/part':
      if (!fileTools) throw Error('filesystem tools are inactive');
      return fileTools.handle(operation, args, callHost);
    case 'skills/open': {
      if (skillTools) throw Error('skill tools are already active');
      const { createSkillHandlers } = await loadAdapter(args.adapter);
      const packagedPreset = args.settings.packagedPreset === true
        ? join(dirname(require.resolve('@deepseek-ai/dsh-agent-preset/package.json')), 'skills') : undefined;
      const handlers = createSkillHandlers(new Context(), loadDsh, args.measureStartup, packagedPreset);
      try {
        const schema = await handlers.handle(operation, args.settings, callHost);
        skillTools = handlers;
        return schema;
      } catch (error) {
        await handlers.dispose();
        throw error;
      }
    }
    case 'skills/list':
    case 'skills/compose':
    case 'skills/execute':
    case 'response-next':
      if (!skillTools) throw Error('skill tools are inactive');
      return skillTools.handle(operation, args, callHost);
    case 'office/open': {
      if (office) throw Error('Office tools are already active');
      const { createOfficeHandlers } = await loadAdapter(args.adapter);
      const handlers = createOfficeHandlers(new Context(), loadDsh);
      try {
        await handlers.open(args.settings);
        office = handlers;
        return true;
      } catch (error) {
        await handlers.dispose();
        throw error;
      }
    }
    case 'office/execute':
      if (!office) throw Error('Office tools are inactive');
      return office.execute(args, callHost);
    case 'workspace-dependencies/execute': {
      const scope = new Context();
      try {
        const upstream = await loadDsh('dsh-tool-workspace-dependencies');
        if ((await upstream.readPrimaryRuntime(args.config.source)).desktopVersion !== release) {
          throw Error('the primary runtime does not match the locked Desktop');
        }
        for (const name of ['dsh-system-prompt', 'dsh-tools', 'dsh-tool-executor-native']) {
          const pkg = await loadDsh(name);
          await scope.plugin(pkg.default ?? pkg);
        }
        await scope.plugin(upstream, args.config);
        const { schemas } = scope.tools.selectExecutor().describe(scope.tools.definitions());
        if (schemas.length !== 1 || !isDeepStrictEqual(JSON.parse(JSON.stringify(schemas[0])), args.schema)) {
          throw Error('workspace dependency tool schema differs from the locked definition');
        }
        const { results, concluded, additionalContexts } = await scope.tools.execute({
          calls: [{ type: 'tool-call', id: args.callId, name: 'load_workspace_dependencies', arguments: args.arguments }],
          signal: new AbortController().signal,
        });
        if (results.length !== 1 || concluded || additionalContexts.length) throw Error('invalid workspace dependency result');
        return results[0];
      } finally {
        await scope.fiber.dispose();
      }
    }
    case 'shell/open': {
      if (shell) throw Error('PowerShell tool is already active');
      const { createShellHandlers } = await loadAdapter(args.adapter);
      const workflow = args.workflow ? (await loadAdapter(args.workflow)).createWorkflowActivation : undefined;
      const handlers = createShellHandlers(Context, loadDsh, name => name === 'package.json' ?
        resolve(process.argv[1], 'package.json') : require.resolve(name), workflow);
      try {
        const schema = await handlers.open(args.settings);
        shell = handlers;
        return schema;
      } catch (error) {
        await handlers.dispose();
        throw error;
      }
    }
    case 'shell/execute':
      if (!shell) throw Error('PowerShell tool is inactive');
      return shell.execute(args, callHost);
    case 'shell/updates':
    case 'shell/finish':
      if (!shell) throw Error('PowerShell tool is inactive');
      return shell.updates(args, operation === 'shell/finish', callHost);
    case 'shell/pulse':
      if (!shell) throw Error('PowerShell tool is inactive');
      return shell.pulse(args, callHost);
    case 'shell/page':
      if (!shell) throw Error('PowerShell tool is inactive');
      return shell.page();
    case 'shell/job-ui':
      if (!shell) throw Error('PowerShell tool is inactive');
      return shell.jobUi(args);
    case 'mcp/open': {
      if (mcp) throw Error('MCP tools are already active');
      const { createMcpHandlers } = await loadAdapter(args.adapter);
      const handlers = createMcpHandlers(new Context(), loadDsh, args.measureStartup);
      try {
        const response = await handlers.open(args.settings);
        mcp = handlers;
        return response;
      } catch (error) {
        await handlers.dispose();
        throw error;
      }
    }
    case 'mcp/execute':
      if (!mcp) throw Error('MCP tools are inactive');
      return mcp.execute(args, callHost);
    case 'mcp/page':
      if (!mcp) throw Error('MCP tools are inactive');
      return mcp.page();
    case 'mcp/close': {
      if (!mcp) throw Error('MCP tools are inactive');
      const reply = await mcp.close();
      mcp = undefined;
      return reply;
    }
    case 'web/open': {
      if (web) throw Error('web tools are already active');
      const { createWebHandlers } = await loadAdapter(args.adapter);
      const handlers = createWebHandlers(new Context(), loadDsh, args.measure);
      try {
        const response = await handlers.open(args.settings);
        web = handlers;
        return response;
      } catch (error) {
        await handlers.dispose();
        throw error;
      }
    }
    case 'web/execute':
      if (!web) throw Error('web tools are inactive');
      return web.execute(args, callHost);
    case 'web/page':
      if (!web) throw Error('web tools are inactive');
      return web.page();
    case 'web/close': {
      if (!web) throw Error('web tools are inactive');
      const reply = await web.close();
      web = undefined;
      return reply;
    }
    case 'web/render-html': {
      const { formatFetchOutput, fetchMetaFromValue, DEFAULT_FETCH_MAX_OUTPUT_CHARS } = await loadDsh('dsh-tool-web');
      const value = { ...args, body: { kind: 'html', content: args.body } };
      const text = formatFetchOutput(value, DEFAULT_FETCH_MAX_OUTPUT_CHARS);
      return { content: [{ type: 'text', text }], meta: fetchMetaFromValue(value, DEFAULT_FETCH_MAX_OUTPUT_CHARS) };
    }
    default: throw Error('unsupported executor operation');
  }
}

// Keep each adapter's mutable state, mounts and pagination together. The
// root service registry and legacy title/tools share one lane.
function executorLane(operation) {
  const family = operation.split('/')[0];
  if (operation === 'response-next') return 'skills';
  if (operation === 'web/render-html') return operation;
  return ['team', 'fs', 'skills', 'office', 'workspace-dependencies', 'workspace-changes', 'shell', 'mcp', 'web']
    .includes(family) ? family : 'root';
}

await serveExecutor(handle, async () => {
  try {
    try {
      try {
        try {
          try {
            try {
              await team?.handlers.dispose();
            } finally {
              await web?.dispose();
            }
          } finally {
            await mcp?.dispose();
          }
        } finally {
          await shell?.dispose();
        }
      } finally {
        await skillTools?.dispose();
      }
    } finally {
      try { await office?.dispose(); } finally { await fileTools?.dispose(); }
    }
  } finally {
    await context.fiber.dispose();
  }
}, executorLane);
