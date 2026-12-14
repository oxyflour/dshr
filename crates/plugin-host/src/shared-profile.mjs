import { AsyncLocalStorage } from 'node:async_hooks';

// The Rust driver owns these capabilities in this Headless profile.
const rustOwned = new Set([
  '@deepseek-ai/dsh-headless', '@deepseek-ai/dsh-agent-loop',
  '@deepseek-ai/dsh-session-persistence-jsonl', '@deepseek-ai/dsh-session-checkpoint-policy',
  '@deepseek-ai/dsh-session-title', '@deepseek-ai/dsh-session-title-first-prompt-llm',
  '@deepseek-ai/dsh-agent-instructions', '@deepseek-ai/dsh-tool-skill',
  '@deepseek-ai/dsh-agent-team', '@deepseek-ai/dsh-tool-agent-team',
]);
let context, agentEvents, deepFreeze, BlockAssembler, markAgentLoopRequest, cordisDriver;
const tools = new Map();
const mirrors = new Map();
const currentCall = new AsyncLocalStorage();
const registryRelease = dsh === '0.3.0-rc.1';
const registeredTools = (ctx, scope) => registryRelease ? ctx.tools.getAll(scope) : ctx.tools.definitions(scope);

async function start(args) {
  ({ agentEvents } = await import(locked('dsh-agent')));
  ({ deepFreeze } = await import(locked('dsh-util-values')));
  ({ BlockAssembler, markAgentLoopRequest } = await import(locked('dsh-llm')));
  cordisDriver = !args.nativeAgentLoop;
  const suppressed = new Set(rustOwned);
  if (cordisDriver) suppressed.delete('@deepseek-ai/dsh-agent-loop');
  context = await bootProfile(await profileLocation(args.name), args, suppressed,
    cordisDriver ? attachDriverPersistence : undefined);
  if (!context.sessions || !context.agents || !context.tools) throw Error('the shared profile requires sessions, agents and tools');
  const definitions = new Map(registeredTools(context).map(tool => [tool.name, tool]));
  for (const name of args.tools) {
    const tool = definitions.get(name);
    if (!tool) throw Error(`unknown allowed tool ${name}`);
    tools.set(name, tool);
  }
  if (cordisDriver) attachDriverGuards(context, args.tools);
  else context.on('session/flush', async session => {
    const call = currentCall.getStore();
    if (!call || session !== call.session) throw Error('shared session flush is outside its tool call');
    const nextSeq = session.seq;
    const receipt = await call.callHost('session/flush', { sessionId: session.id, callId: call.id, nextSeq });
    if (receipt.sessionId !== session.id || receipt.callId !== call.id || receipt.nextSeq !== nextSeq) {
      throw Error('Rust did not confirm the shared session flush');
    }
  });
  const allowed = [...tools.values()];
  const { projectToolSchema } = await import(locked('dsh-tools'));
  const schemas = registryRelease ? allowed.map(tool => projectToolSchema(tool, false))
    : context.tools.selectExecutor().describe(allowed).schemas;
  const modelStream = !!context.llm &&
    context.events.dispatch('waterfall', [context.llm, 'llm/stream']).length > 0;
  return { modelStream, tools: schemas.map(schema => ({ schema, timeoutMs: tools.get(schema.name)?.timeoutMs ?? null })) };
}

function applyEvents(session, events, fromSeq, attached) {
  if (session.seq !== fromSeq) throw Error('shared session cursor does not match');
  for (const event of events) {
    if (event.seq !== session.seq) throw Error('noncontiguous shared session update');
    // The pinned Session.append() creates new timestamps. The ingest path
    // publishes the exact already-committed v4 event to the original projections.
    session.commit(deepFreeze(event), attached ? session.publicationEntry() : undefined);
  }
}

async function sync({ header, sessionId, inheritedEventCount, fromSeq, events }) {
  const mirror = mirrors.get(sessionId);
  if (mirror) {
    if ([...mirror.running].some(signal => !signal.aborted)) throw Error('cannot sync during an active shared tool call');
    if (header !== null) throw Error('shared session was already opened');
    applyEvents(mirror.session, events, fromSeq, true);
    return { nextSeq: mirror.session.seq };
  }
  if (header?.version !== 4 || header?.id !== sessionId || fromSeq !== 0) {
    throw Error('shared Cordis requires an initial v4 session snapshot');
  }
  const setup = { meta: header };
  let localStart = 0;
  if (header.isSeeded) {
    const marker = events[inheritedEventCount];
    if (marker?.type !== 'session/end-seed' || marker.data.inherited !== true || marker.seq !== inheritedEventCount) {
      throw Error('shared seeded session is missing its inherited boundary');
    }
    localStart = inheritedEventCount + 1;
    setup.seed = events.slice(0, localStart);
    setup.inheritedEventCount = inheritedEventCount;
  }
  const { type, ...meta } = header;
  const session = registryRelease
    ? await registrySession(name => import(locked(name)), context, sessionId, meta,
        setup.seed ?? [], setup.inheritedEventCount ?? 0, 'create')
    : context.sessions.prepare(sessionId, setup);
  applyEvents(session, events.slice(localStart), localStart, false);
  Object.defineProperty(session, 'append', { value() { throw Error('the Rust host owns session writes'); } });
  const detach = context.sessions.enter(session);
  try {
    context.sessions.announce(session);
    const agent = { id: sessionId, session, ctx: context };
    const detachAgent = context.agents.enter(agent);
    mirrors.set(sessionId, { session, agent, dispatch: agentEvents(context, agent), detach, detachAgent, running: new Set() });
    return { nextSeq: session.seq };
  } catch (error) {
    detach();
    throw error;
  }
}

function closeSession(sessionId) {
  const mirror = mirrors.get(sessionId);
  if (!mirror) return null;
  if ([...mirror.running].some(signal => !signal.aborted)) throw Error('cannot detach an active shared session');
  mirrors.delete(sessionId);
  try { mirror.detachAgent(); } finally { mirror.detach(); }
  return null;
}

function registeredTool(name, agent) {
  const tool = tools.get(name);
  if (!tool || !registeredTools(context, agent).includes(tool)) throw Error(`tool ${name} is no longer registered`);
  return tool;
}

async function streamModel({ options, sessionId, nextSeq }, { signal, callHost }) {
  if (options.sessionId !== sessionId || !context.llm) throw Error('model stream has no corresponding live session');
  const bound = { sessionId, nextSeq };
  async function* upstream() {
    while (!signal.aborted) {
      const chunk = await callHost('model/next', bound);
      yield chunk;
      if (chunk.type === 'finish') return;
    }
    signal.throwIfAborted();
  }
  const request = markAgentLoopRequest(Object.freeze({ ...deepFreeze(options), signal }));
  const assembled = new BlockAssembler();
  const order = new Map();
  const streamed = new Set();
  let finished = false;
  for await (const chunk of context.waterfall(context.llm, 'llm/stream', request, upstream)) {
    signal.throwIfAborted();
    if (finished) throw Error('shared model middleware yielded after finish');
    assembled.push(chunk);
    if (chunk.type === 'finish') finished = true;
    if (chunk.type === 'block-start') {
      if (!order.has(chunk.index)) order.set(chunk.index, chunk.blockType);
      continue;
    }
    let delta;
    if (chunk.type === 'text-delta' || chunk.type === 'reasoning-delta') {
      const type = chunk.type === 'text-delta' ? 'text' : 'reasoning';
      if (!order.has(chunk.index)) order.set(chunk.index, type);
      streamed.add(chunk.index);
      delta = chunk;
    } else if (chunk.type === 'tool-call-delta') {
      if (!order.has(chunk.index)) order.set(chunk.index, 'tool-call');
    } else if (chunk.type === 'block-end') {
      const { type, text } = chunk.block;
      if (!order.has(chunk.index)) order.set(chunk.index, type);
      if ((type === 'text' || type === 'reasoning') && !streamed.has(chunk.index) && text) {
        delta = { type: type + '-delta', index: chunk.index, text };
      }
    }
    if (delta) await callHost('model/delta', { ...bound, delta });
  }
  if (!finished) throw Error('shared model middleware did not yield a finish');
  const { kind, failure } = assembled.finish;
  if (kind === 'error' || kind === 'aborted') {
    const code = typeof failure?.code === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/.test(failure.code)
      ? failure.code : 'PROVIDER_FAILED';
    const status = failure?.status;
    return { finish: kind, code, ...(Number.isSafeInteger(status) && status >= 100 && status <= 599 && { status }) };
  }
  const indexes = [...order].filter(([, type]) => kind !== 'max-tokens' || type !== 'tool-call');
  const blocks = assembled.blocks().map((block, position) => {
    const [index, type] = indexes[position] ?? [];
    if (type !== block.type || !['tool-call', 'text', 'reasoning'].includes(type)) {
      throw Error('shared model block is not supported by the Rust driver');
    }
    return type === 'tool-call' ? block : { type, index };
  });
  const usage = assembled.usage;
  const totalTokens = usage && (usage.totalTokens ?? usage.inputTokens + usage.outputTokens +
    (usage.cacheReadTokens ?? 0) + (usage.cacheWriteTokens ?? 0));
  return { finish: kind, blocks, usage: usage && { ...usage, totalTokens }, replayState: assembled.replayState };
}

async function handle(operation, args, { signal, callHost }) {
  if (operation === 'hello') return { dsh, cordis };
  if (operation === 'profile/start' && !context) return await start(args);
  if (!context) throw Error('the shared profile has not started');
  if (operation === 'agent/drive' && cordisDriver) return await driveAgent(context, args, {signal, callHost});
  if (operation === 'session/sync') return sync(args);
  if (operation === 'session/close') return closeSession(args.sessionId);
  const mirror = mirrors.get(args.sessionId);
  if (!mirror) throw Error('shared operation has no corresponding live session');
  const { session, agent, dispatch, running } = mirror;
  const before = session.seq;
  let result;
  if (args.nextSeq !== before) throw Error('shared operation does not match the synced session');
  if (operation === 'tools/plan') {
    return args.calls.map(call => {
      const tool = registeredTool(call.name, agent);
      if (!tool.isConcurrencySafe) return false;
      let parameters;
      try { parameters = JSON.parse(call.arguments); } catch { return false; }
      return tool.isConcurrencySafe(parameters) === true;
    });
  } else if (operation === 'agent/pre-step') {
    const { turn, step, messages, modelSelection } = args;
    result = await dispatch.waterfall('agent/pre-step', { turn, step, messages, modelSelection, signal },
      () => Promise.resolve({ kind: 'enter', messages }));
  } else if (operation === 'model/stream') {
    running.add(signal);
    try {
      result = await streamModel(args, { signal, callHost });
    } finally {
      running.delete(signal);
    }
  } else if (operation === 'tool/execute') {
    const { name, callId, arguments: parameters } = args;
    registeredTool(name, agent);
    running.add(signal);
    let batch;
    try {
      batch = await currentCall.run({ id: callId, session, callHost }, () => context.tools.execute({ agent, signal,
        calls: [{ type: 'tool-call', name, id: callId, arguments: parameters }] }));
    } finally {
      running.delete(signal);
    }
    const [settled] = batch.results;
    if (batch.results.length !== 1 || settled.callId !== callId || batch.concluded || batch.additionalContexts.length) {
      throw Error('unexpected result from the shared tool executor');
    }
    result = settled.result;
  } else throw Error('unsupported shared profile operation');
  signal.throwIfAborted();
  if (session.seq !== before) throw Error('shared session was changed outside the Rust driver');
  return result;
}

await serveShared(handle, async () => {
  try {
    for (const sessionId of mirrors.keys()) closeSession(sessionId);
  } finally {
    await context?.fiber.dispose();
  }
});
