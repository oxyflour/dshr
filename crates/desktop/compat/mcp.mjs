const publicName = /^mcp__[A-Za-z0-9_-]{1,59}$/;
const resourceTools = new Set(['list_mcp_resources', 'list_mcp_resource_templates', 'read_mcp_resource']);
const isMcpTool = name => publicName.test(name) || resourceTools.has(name);
const scheduleTools = new Set(['schedule_create', 'schedule_list', 'schedule_view', 'schedule_edit']);

export function hasMcpServers(ctx) {
  const manager = ctx.get('mcpManager');
  return manager?.list().some(({ status }) => status.state !== 'disabled')
    || ctx.tools.definitions().some(({ name }) => isMcpTool(name));
}

export function mountMcp(ctx, lifetime, selectedSession) {
  const versions = new WeakMap();
  const pending = new Map();
  const ownedSessions = new Map();
  let versionsCount = 0;

  function generation(tool) {
    if (!versions.has(tool)) versions.set(tool, versionsCount++);
    return versions.get(tool);
  }

  function acquireSession(id, workspace, delegation) {
    let entry = ownedSessions.get(id);
    if (!entry) {
      const current = ctx.sessions.get(id);
      if (current) return current.header.cwd === workspace ? { live: current, release() {} } : undefined;
      // Rust owns the durable checkpoints. No creation event or writes are
      // published for this temporary, read-only session in the original store.
      const live = ctx.sessions.prepare(id, { meta: { cwd: workspace, ...delegation } });
      entry = { live, detach: ctx.sessions.enter(live), count: 0 };
      ownedSessions.set(id, entry);
    }
    if (entry.live.header.cwd !== workspace) return undefined;
    entry.count++;
    return { live: entry.live, release() {
      if (--entry.count === 0) {
        ownedSessions.delete(id);
        entry.detach();
      }
    } };
  }

  async function handle(request, signal) {
    const { operation, preset, session, workspace } = request;
    if (operation === 'schedule-archive-activity' && typeof session === 'string') {
      const activity = await ctx.waterfall('workspace/session-activity', { sessionId: session }, async () => []);
      return activity.filter(({ kind }) => kind === 'schedule').flatMap(({ items }) => items);
    }
    if (operation === 'schedule-archive-stop' && typeof session === 'string') {
      await ctx.parallel('workspace/session-stop', { sessionId: session });
      return true;
    }
    const inSelectedSession = selectedSession === undefined || selectedSession === (request.rootSession ?? session);
    const scheduleEnabled = request.includeSchedule === true;
    const allowName = name => (inSelectedSession && isMcpTool(name)) || (scheduleEnabled && scheduleTools.has(name));
    if (!inSelectedSession && !scheduleEnabled) return null;
    if (operation === 'catalog' && !scheduleEnabled && !hasMcpServers(ctx)) return { definitions: [], instructions: [] };
    const registry = ctx.get('agentPresets');
    await using scope = preset == null && !scheduleEnabled ? undefined : await registry?.acquireScope(preset ?? undefined);
    signal.throwIfAborted();
    const key = scope?.key;
    const tools = ctx.tools;
    if (operation === 'catalog') {
      const manager = inSelectedSession ? ctx.get('mcpManager') : undefined;
      if (manager?.list().some(({ status }) => status.state === 'connecting')) {
        const startup = AbortSignal.any([signal, AbortSignal.timeout(3000)]);
        for await (const servers of manager.watch(startup)) {
          if (!servers.some(({ status }) => status.state === 'connecting')) break;
        }
        signal.throwIfAborted();
      }
      const definitions = tools.schemas(key).flatMap(schema => {
        if (!allowName(schema.name)) return [];
        const tool = tools.executable(schema.name, key);
        return tool ? [{ ...schema, output: tool.output.schema, generation: generation(tool) }] : [];
      });
      const assembly = definitions.length === 0 ? undefined
        : await ctx.get('systemPrompt')?.assemble({ scope: key, signal });
      const hasSchedule = definitions.some(({ name }) => scheduleTools.has(name));
      const hasMcp = definitions.some(({ name }) => isMcpTool(name));
      const instructions = assembly?.sections.filter(({ name }) => (hasSchedule && name === 'tool:schedule')
        || (hasMcp && (name.startsWith('mcp:') || name === 'mcp-resource-servers')))
        .map(({ text }) => text).filter(Boolean) ?? [];
      return { definitions, instructions };
    }

    const { name, callId, rootCallId, arguments: args } = request;
    if (operation !== 'execute' || !allowName(name) || typeof args !== 'string') return null;
    const schedule = scheduleTools.has(name);
    const options = { ...request.modelSelection };
    if (schedule && request.rootSession !== session) options.subagentDepth = 1;
    const agent = { id: session, options };
    const { createScope, bindScopeParent } = await import(process.env.DSHR_COMPAT_SCOPE_MODULE);
    const callerScope = schedule ? createScope(ctx, agent, { parent: key }) : undefined;
    await using caller = callerScope && { [Symbol.asyncDispose]: callerScope.dispose };
    if (callerScope) {
      agent.ctx = callerScope.ctx;
    } else if (key !== undefined) {
      bindScopeParent(agent, key);
    }
    signal.throwIfAborted();
    const tool = tools.executable(name, agent);
    if (!tool || generation(tool) !== request.generation) return null;
    const delegation = typeof request.parentSession === 'string'
      ? { origin: 'subagent', parentSession: request.parentSession, delegationDepth: request.delegationDepth } : undefined;
    const acquired = acquireSession(session, workspace, delegation);
    if (!acquired) return null;
    agent.session = acquired.live;
    try {
      if (typeof rootCallId === 'string') {
        const { ToolExecutionPipeline } = await import(process.env.DSHR_COMPAT_MCP_PIPELINE_MODULE);
        const pipeline = new ToolExecutionPipeline(ctx, {
          get: (requested, scope) => requested === name && tools.executable(name, scope) === tool ? tool : undefined,
        });
        // The isolated run_code worker owns the enclosing dispatch and the Rust checkpoint.
        const prepared = await pipeline.prepare({
          agent, signal, name, callId, rootCallId, arguments: JSON.parse(args), parent: Symbol(rootCallId),
        });
        const outcome = prepared.kind === 'dispatch' ? await pipeline.dispatch(prepared.exec) : prepared;
        const result = await pipeline.complete(prepared.exec, outcome);
        if (result.additionalContexts?.length || result.concludesTurn) return null;
        return { content: result.content, isError: result.isError, error: result.error, value: result.value };
      }
      const result = await tools.execute({
        agent, signal, calls: [{ type: 'tool-call', id: callId, name, arguments: args }],
      });
      const [settled] = result.results;
      if (result.results.length !== 1 || settled.callId !== callId || result.additionalContexts.length || result.concluded) return null;
      return { content: settled.result.content, isError: settled.result.isError,
        error: settled.result.error, meta: settled.result.meta };
    } finally {
      acquired.release();
    }
  }

  function receive(message) {
    const { type, id, request } = message ?? {};
    if (type === 'dshr:mcp-cancel') {
      pending.get(id)?.abort();
      return;
    }
    if (type !== 'dshr:mcp-request' || lifetime.aborted || pending.has(id)) return;
    const local = new AbortController();
    pending.set(id, local);
    const signal = AbortSignal.any([lifetime, local.signal]);
    void handle(request, signal).catch(() => null).then(async result => {
      let payload = JSON.stringify(result);
      if (Buffer.byteLength(payload) > 288 * 1024 * 1024) payload = 'null';
      for (let offset = 0; process.connected && !signal.aborted && offset < payload.length;) {
        let end = Math.min(offset + 128 * 1024, payload.length);
        if (end < payload.length && /[\uD800-\uDBFF]/.test(payload[end - 1])) end--;
        const part = payload.slice(offset, end);
        offset = end;
        await new Promise(resolve => process.send(
          { type: 'dshr:mcp-result', id, part, more: offset < payload.length }, resolve,
        ));
      }
    }).catch(() => local.abort()).finally(() => pending.delete(id));
  }
  process.on('message', receive);
  return () => {
    process.off('message', receive);
    for (const controller of pending.values()) controller.abort();
  };
}
