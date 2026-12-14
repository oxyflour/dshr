import { AsyncLocalStorage } from 'node:async_hooks';
import { setTimeout as delay } from 'node:timers/promises';

const packages = new Map([
  ['system-prompt', 'dsh-system-prompt'], ['tools', 'dsh-tools'],
  ['tool-executor-native', 'dsh-tool-executor-native'], ['tool-registry-native', 'dsh-tool-registry-native'], ['timeout-policy', 'dsh-tool-call-timeout-policy'],
  ['web', 'dsh-web'], ['web-fetch-http', 'dsh-web-fetch-http'],
  ['web-search-deepseek', 'dsh-web-search-deepseek'], ['web-deepseek-api', 'dsh-web-deepseek-api'],
]);

export function createWebHandlers(context, load, measure, withFetchAudit) {
  const activeCall = new AsyncLocalStorage();
  let schemas;
  let route;
  let searchAudit;
  let owner;
  let response;
  let offset;

  async function auditedFetch(resource, init) {
    const current = activeCall.getStore();
    if (current && needsWebAudit(current, init, searchAudit)) {
      const index = current.audits.findIndex(audit => audit.endpoint === resource
        && JSON.stringify(audit.body) === init?.body);
      if (index === -1) throw Error('original web request did not match its audit');
      const [audit] = current.audits.splice(index, 1);
      await current.requestHost('web/audit', { id: current.id, callId: current.callId, audit });
      init.signal?.throwIfAborted();
    }
  }

  async function open(settings) {
    const started = measure ? performance.now() : undefined;
    route = settings.modelRoute;
    searchAudit = settings.searchAudit;
    await mountWebAuth(context, load, settings);
    const currentAgent = () => activeCall.getStore()?.agent;
    context.provide('agents', {
      currentInitiator: currentAgent,
      list: () => currentAgent() ? [currentAgent()] : [],
      get: id => currentAgent()?.id === id ? currentAgent() : undefined,
    });
    const beforeImport = measure ? performance.now() : undefined;
    const mounts = await Promise.all([...settings.shared, ...settings.mounts].map(async ({ id, config }) => {
      if (!packages.has(id)) throw Error('unexpected web dependency ' + id);
      const plugin = await load(packages.get(id));
      if (id === 'system-prompt' && config) {
        const { toolOrder: _, ...rest } = config;
        config = rest;
      }
      return { plugin: plugin.default ?? plugin, config: config ?? undefined };
    }));
    const imported = measure ? performance.now() : undefined;
    for (const { plugin, config } of mounts) await context.plugin(plugin, config);
    const mounted = measure ? performance.now() : undefined;
    const toolPlugin = await load('dsh-tool-web');
    const toolImported = measure ? performance.now() : undefined;
    await context.plugin(toolPlugin, settings.tool ?? undefined);
    const toolMounted = measure ? performance.now() : undefined;
    const ready = new Set();
    for (const name of settings.grants) {
      const available = name === 'web_search' ? await context.web.searchReady(route) : await context.web.fetchReady(route);
      if (available) ready.add(name);
    }
    const visible = (load.registryRelease ? context.tools.getAll() : context.tools.definitions())
      .filter(definition => ready.has(definition.name));
    const { projectToolSchema } = await load('dsh-tools');
    schemas = load.registryRelease ? visible.map(tool => projectToolSchema(tool, false))
      : context.tools.selectExecutor().describe(visible).schemas;
    const names = new Set(schemas.map(schema => 'tool:' + schema.name));
    const definitions = new Map(visible.map(definition => [definition.name, definition]));
    const { sections } = await context.systemPrompt.assemble({ toolSet: { view: () => definitions } });
    const benchmark = measure ? {
      environmentMs: beforeImport - started, dependencyImportMs: imported - beforeImport,
      dependencyMountMs: mounted - imported, toolImportMs: toolImported - mounted,
      toolMountMs: toolMounted - toolImported, definitionsMs: performance.now() - toolMounted,
    } : undefined;
    return respond({ schemas, instructions: sections.filter(section => names.has(section.name)).map(section => section.text), benchmark });
  }

  async function execute(args, callHost) {
    if (response !== undefined) throw Error('previous web reply has not been consumed');
    const { id, workspace, name, callId, question } = args;
    if (![id, workspace, callId].every(text => typeof text === 'string' && text.length > 0)
      || typeof args.arguments !== 'string' || !schemas.some(schema => schema.name === name)) {
      throw Error('invalid web tool authority');
    }
    if (owner && (owner.id !== id || owner.workspace !== workspace)) throw Error('unexpected web session');
    owner ??= { id, workspace };

    let pending = Promise.resolve();
    function requestHost(operation, data) {
      const next = pending.then(() => callHost(operation, data));
      pending = next.catch(() => {});
      return next;
    }
    const audits = [];
    const agent = { id, model: { current: () => ({ provider: route }) }, session: {
      id, header: { id, cwd: workspace }, surface: { nodes: [] },
      requestContext: () => ({ provider: route }),
      deriveMessages: () => question ? [question] : [],
      append(kind, audit) {
        if (kind !== WEB_SEARCH_AUDIT || name !== 'web_search') throw Error('unexpected web event');
        audits.push(audit);
      },
    } };
    const cancel = new AbortController();
    const completed = new AbortController();
    const poll = (async () => {
      try {
        for (;;) {
          await delay(100, undefined, { signal: completed.signal });
          if (await requestHost('web/cancel', null)) {
            cancel.abort(Error('web call cancelled'));
            return;
          }
        }
      } catch (error) {
        if (!completed.signal.aborted) cancel.abort(error);
      }
    })();
    try {
      const benchmark = measure ? {} : undefined;
      const result = await activeCall.run({ id, callId, name, agent, audits, requestHost }, () => withFetchAudit(auditedFetch, async () => {
        const started = measure ? performance.now() : undefined;
        if (load.registryRelease) {
          await context.parallel('agent/created', { agent });
          if (!context.tools.get(name, agent)) throw Error('Web tool is unavailable on this route');
        }
        const toolSet = load.registryRelease ? undefined
          : await context.tools.resolve({ agent, modelSelection: { provider: route }, signal: cancel.signal });
        const resolved = measure ? performance.now() : undefined;
        try {
          const execution = await context.tools.execute({ agent, toolSet, signal: cancel.signal,
            calls: [{ type: 'tool-call', id: callId, name, arguments: args.arguments }],
          });
          if (benchmark) {
            benchmark.resolveMs = resolved - started;
            benchmark.executeMs = performance.now() - resolved;
          }
          return execution;
        } finally {
          toolSet?.dispose();
        }
      }));
      const [settled] = result.results;
      if (result.results.length !== 1 || settled.callId !== callId || result.additionalContexts.length || result.concluded) {
        throw Error('original web plugin did not settle the admitted tool call');
      }
      return respond(measure ? { result: settled.result, benchmark } : settled.result);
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
    if (response === undefined) throw Error('no pending web response');
    let end = Math.min(offset + 256 * 1024, response.length);
    const last = response.charCodeAt(end - 1);
    if (end < response.length && last >= 0xd800 && last <= 0xdbff) end--;
    const part = response.slice(offset, end);
    offset = end;
    const more = end < response.length;
    if (!more) response = undefined;
    return { part, more };
  }

  async function dispose() {
    await context.fiber.dispose();
  }

  return { open, execute, page, dispose, async close() { await dispose(); return respond(null); } };
}
