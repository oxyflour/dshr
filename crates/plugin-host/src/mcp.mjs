import { setTimeout as delay } from 'node:timers/promises';

const packages = new Map([
  ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
  ['tool-executor-native', 'dsh-tool-executor-native'], ['tool-registry-native', 'dsh-tool-registry-native'], ['timeout-policy', 'dsh-tool-call-timeout-policy'],
]);

export function createMcpHandlers(context, load, measureStartup, registryRelease) {
  let project;
  let schemas;
  let owner;
  let response;
  let offset;
  let clients = [];
  let connectionStatusOf;

  function describe() {
    if (registryRelease) return context.tools.getAll().map(tool => project(tool, false));
    return context.tools.selectExecutor().describe(context.tools.definitions()).schemas;
  }

  async function open(settings) {
    if (registryRelease) {
      project = (await load('dsh-tools')).projectToolSchema;
      await context.plugin((await load('dsh-session-data')).SessionDataService);
      await context.plugin((await load('dsh-session-projection')).default);
    }
    const started = measureStartup ? performance.now() : undefined;
    const times = [];
    const mark = () => { if (measureStartup) times.push(performance.now()); };
    const shared = await Promise.all(settings.shared.map(async ({ id, config }) => {
      if (!packages.has(id)) throw Error('unexpected MCP dependency ' + id);
      const plugin = await load(registryRelease && id === 'tool-executor-native'
        ? 'dsh-tool-registry-native' : packages.get(id));
      if (id === 'system-prompt' && config) {
        // This context supplies the MCP sections. Rust orders the merged tool set.
        const { toolOrder: _, ...rest } = config;
        config = rest;
      }
      return { plugin: plugin.default ?? plugin, config: config ?? undefined };
    }));
    mark();
    for (const { plugin, config } of shared) await context.plugin(plugin, config);
    if (settings.resources) {
      const resources = await load('dsh-mcp-resources');
      await context.plugin(resources.default, settings.resourceConfig ?? undefined);
    }
    mark();
    const plugin = await load('dsh-mcp-client');
    mark();
    connectionStatusOf = plugin.connectionStatusOf;
    clients = settings.servers.map(config => context.plugin(plugin, config));
    await Promise.all(clients);
    mark();
    const available = describe();
    schemas = new Map(settings.tools.map(name => {
      const schema = available.find(schema => schema.name === name);
      if (!schema) throw Error('configured MCP service did not publish the granted tool ' + name);
      return [name, JSON.stringify(schema)];
    }));
    const { sections } = await context.systemPrompt.assemble();
    const instructions = sections.filter(section => (section.name.startsWith('mcp:') || section.name === 'mcp-resource-servers'))
      .map(section => section.text).filter(Boolean);
    const benchmark = measureStartup ? {
      sharedImportMs: times[0] - started,
      sharedMountMs: times[1] - times[0],
      clientImportMs: times[2] - times[1],
      serverStartupMs: times[3] - times[2],
      definitionsMs: performance.now() - times[3],
    } : undefined;
    return respond({ schemas: [...schemas.values()].map(schema => JSON.parse(schema)), instructions, benchmark });
  }

  async function execute(args, callHost) {
    if (response !== undefined) throw Error('previous MCP reply has not been consumed');
    const { id, workspace, name, callId } = args;
    if (![id, workspace, callId, name].every(text => typeof text === 'string' && text.length > 0)
      || typeof args.arguments !== 'string' || !schemas.has(name)) throw Error('invalid MCP tool authority');
    if (owner && (owner.id !== id || owner.session.header.cwd !== workspace)) throw Error('unexpected MCP session');
    owner ??= { id, session: { id, header: { id, cwd: workspace }, surface: { nodes: [] } } };
    const current = describe().find(schema => schema.name === name);
    if (JSON.stringify(current) !== schemas.get(name)) throw Error('MCP tool definition changed; reopen the CLI to rediscover it');

    const cancel = new AbortController();
    const completed = new AbortController();
    const poll = (async () => {
      try {
        for (;;) {
          await delay(100, undefined, { signal: completed.signal });
          if (await callHost('mcp/cancel', null)) {
            cancel.abort(Error('MCP call cancelled'));
            return;
          }
        }
      } catch (error) {
        if (!completed.signal.aborted) cancel.abort(error);
      }
    })();
    try {
      const result = await context.tools.execute({
        agent: owner, signal: cancel.signal, calls: [{ type: 'tool-call', id: callId, name, arguments: args.arguments }],
      });
      const [settled] = result.results;
      if (result.results.length !== 1 || settled.callId !== callId || result.additionalContexts.length || result.concluded) {
        throw Error('original MCP plugin did not settle the admitted tool call');
      }
      return respond(settled.result);
    } finally {
      completed.abort();
      await poll;
    }
  }

  function respond(result) {
    response = JSON.stringify(result);
    offset = 0;
    return page();
  }

  function page() {
    if (response === undefined) throw Error('no pending MCP response');
    let end = Math.min(offset + 256 * 1024, response.length);
    const last = response.charCodeAt(end - 1);
    if (end < response.length && last >= 0xd800 && last <= 0xdbff) end--;
    const part = response.slice(offset, end);
    offset = end;
    const more = end < response.length;
    if (!more) response = undefined;
    return { part, more };
  }

  let disposal;
  function dispose() {
    return disposal ??= (async () => {
      const statuses = clients.map(fiber => connectionStatusOf(fiber)).filter(Boolean);
      const settled = await Promise.allSettled(clients.map(fiber => fiber.dispose()));
      await context.fiber.dispose();
      const failed = settled.find(result => result.status === 'rejected');
      if (failed) throw failed.reason;
      if (statuses.some(status => {
        const result = status.closure();
        return !result.closeConfirmed || result.cleanupError !== undefined;
      })) throw Error('original MCP connection cleanup was incomplete');
    })();
  }

  return { open, execute, page, dispose, async close() { await dispose(); return respond(null); } };
}
