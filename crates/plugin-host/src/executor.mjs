import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { setImmediate } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const require = createRequire(resolve(process.argv[1], 'package.json'));
const release = require('@deepseek-ai/dsh/package.json').version;
const registryRelease = release === '0.3.0-rc.1';
if (!registryRelease && release !== '0.2.2-rc.5') throw Error('incorrect DSH release');
const cordis = require('@deepseek-ai/cordis/package.json').version;
if (cordis !== (registryRelease ? '4.2.0' : '4.1.0')) throw Error('incorrect Cordis release');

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
const abi = await load('cordis');
const providers = new Map([['sessions', registryRelease ? 'dsh-session-store' : 'dsh-session'], ['sessionProjections', 'dsh-session-projection'], ['agents', 'dsh-agent']]);
const toolPackages = new Map([
  ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
  [registryRelease ? 'tool-registry-native' : 'tool-executor-native', registryRelease ? 'dsh-tool-registry-native' : 'dsh-tool-executor-native'],
  ['timeout-policy', 'dsh-tool-call-timeout-policy'], ['tool-todo', 'dsh-tool-todo'],
]);
const context = callFrame().ctx;
if (registryRelease) await context.plugin((await loadDsh('dsh-session-data')).SessionDataService);
const loaded = new Map();
let mounted;
let tools;
const scoped = createScopedTools(loadDsh, release, () => callFrame().ctx);
let mcp;
let activations = 0;
let sequence = 0;

function state() {
  const hooks = context.events._hooks['llm/stream'] ?? [];
  return { titleActive: Boolean(context.get('sessionTitle')), hooks: hooks.length, activations,
    toolPlugins: tools?.ids ?? [], toolNames: tools ?
      (registryRelease ? context.tools.getAll() : context.tools.definitions()).map(tool => tool.name) : [] };
}

function service(generation) {
  if (!mounted || mounted.generation !== generation) throw Error('stale session-title generation');
  const title = context.get('sessionTitle');
  if (!title) throw Error('session-title is inactive');
  return title;
}

const { onSnapshot, installSessionRoute } = sessionRoutes(loadDsh, context, registryRelease);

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
    if (registryRelease) {
      if (!context.get('sessionProjections')) {
        const projection = context.plugin((await loadDsh('dsh-session-projection')).default);
        fibers.push(projection);
        await projection;
      }
      mounts = mounts.map(row => row.id === 'tool-executor-native' ? { ...row, id: 'tool-registry-native' } : row);
    }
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
    const { projectToolSchema } = await loadDsh('dsh-tools');
    const schemas = registryRelease ? context.tools.getAll().map(tool => projectToolSchema(tool, false))
      : context.tools.selectExecutor().describe(context.tools.definitions()).schemas;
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
      const id = `probe-${++sequence}`;
      const session = registryRelease
        ? await registrySession(loadDsh, context, id, undefined, [], 0, 'create')
        : context.sessions.prepare(id);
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
    case 'tools/deactivate': {
      if (tools?.generation === args.generation) {
        const { fibers } = tools;
        tools = undefined;
        await disposeFibers(fibers);
      }
      return state();
    }
    case 'mcp/open': {
      if (mcp) throw Error('MCP tools are already active');
      const { createMcpHandlers } = await loadAdapter(args.adapter);
      const handlers = createMcpHandlers(callFrame().ctx, loadDsh, args.measureStartup, registryRelease);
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
    default: return scoped.handle(operation, args, callHost);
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
    await mcp?.dispose();
  } finally {
    try { await scoped.dispose(); } finally { await context.fiber.dispose(); }
  }
}, executorLane);
