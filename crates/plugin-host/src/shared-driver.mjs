// One driver lease is bound to the Headless invocation. The worker lets the
// configured factory own the live Agent and asks Rust to persist its events.
let driven;

function attachDriverPersistence(host) {
  host.provide('sessionPersistence', {
    async create(header) {
      if (!driven || header.id !== driven.header.id || header.cwd !== driven.header.cwd ||
          driven.resume || driven.opened) throw Error('invalid shared driver create');
      driven.opened = true;
      return driven.handle;
    },
    async open(id, access) {
      if (!driven || id !== driven.header.id || access !== 'write' ||
          !driven.resume || driven.opened) throw Error('invalid shared driver open');
      driven.opened = true;
      return driven.handle;
    },
  });
}

function attachDriverGuards(ctx, names) {
  const allowed = new Set(names);
  ctx.tools.guard(execution => {
    if (!driven || execution.agent?.session.id !== driven.header.id || !allowed.has(execution.name)) {
      return 'Tool is outside the Rust Headless grant';
    }
  });
  ctx.on('tools/execute', async (execution, next) => {
    if (driven && execution.agent?.session.id === driven.header.id) await ctx.sessions.flush(execution.agent.session);
    return next();
  }, { global:true });
  ctx.on('llm/stream', (options, next) => {
    const session = driven && options.sessionId === driven.header.id && ctx.sessions.get(options.sessionId);
    if (!session) return next();
    return (async function* () {
      await ctx.sessions.flush(session);
      yield* next();
    })();
  }, { global:true });
  ctx.on('session/flush', session => {
    if (!driven || session.id !== driven.header.id || ctx.sessions.get(session.id) !== session) {
      throw Error('invalid shared driver flush');
    }
    return driven.checkpoint(session);
  }, { global:true });
}

async function driveAgent(ctx, { header, resume, eventCount, task, model, reasoningEffort, permissionMode, tools },
    { signal, callHost }) {
  if (driven) throw Error('a shared Cordis driver is already active');
  const sessionId = header.id;
  let cursor = eventCount;
  let pending = Promise.resolve();
  const enqueue = action => pending = pending.then(action);
  const append = async events => {
    if (events.length === 0) return;
    const confirmation = await callHost('driver/append', { sessionId, fromSeq:cursor, events });
    if (confirmation.nextSeq !== cursor + events.length) throw Error('invalid Rust driver write receipt');
    cursor = confirmation.nextSeq;
  };
  const checkpoint = session => enqueue(() => append(session.snapshotEvents(cursor)));
  const handle = {
    header,
    inheritedEventCount:0,
    append: events => enqueue(() => append(events)),
    read: async (from = 0, to = eventCount) => {
      const events = await callHost('driver/read', { sessionId, from, to });
      return { events, eventState:'detached' };
    },
    close: () => pending,
  };
  driven = { header, resume, handle, checkpoint, opened:false };
  let owned;
  try {
    const agentOptions = { ...ctx.agentDefaultModel.currentSelection() };
    if (model != null) agentOptions.model = model;
    if (reasoningEffort != null) agentOptions.reasoningEffort = reasoningEffort;
    const setup = (agentCtx, agent) => {
      const all = ctx.tools.definitions().map(tool => tool.name);
      if (tools.length > 0) agentCtx.tools.restrict({ allow:tools });
      else if (all.length > 0) agentCtx.tools.restrict({ deny:all });
      if (permissionMode != null) agentCtx.permissionPresets.set(agent.session, permissionMode);
    };
    owned = resume
      ? await ctx.agents.resume({ resumeSessionId:sessionId, agentOptions, setup, signal })
      : await ctx.agents.create({ sessionId, meta:header, agentOptions, setup, signal });
    const { agent } = owned;
    if (agent.session.id !== sessionId || !driven.opened) throw Error('factory did not acquire the Rust session');
    const cancel = () => agent.cancel({ kind:'user' });
    signal.addEventListener('abort', cancel, {once:true});
    try {
      signal.throwIfAborted();
      await agent.whenIdle();
      signal.throwIfAborted();
      const { createUserMessage } = await import(locked('dsh-llm'));
      agent.followup(createUserMessage({ source:{kind:'user'}, content:[{type:'text', text:task}] }));
      await agent.whenIdle();
      signal.throwIfAborted();
      await ctx.sessions.flush(agent.session);
      return { sessionId, nextSeq:cursor };
    } finally {
      signal.removeEventListener('abort', cancel);
    }
  } finally {
    try {
      await owned?.dispose();
    } finally {
      driven = undefined;
    }
  }
}
