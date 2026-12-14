async function replyInChunks(value, callHost, signal) {
  const text = JSON.stringify(value ?? null);
  for (let offset = 0; offset < text.length;) {
    signal.throwIfAborted();
    let end = Math.min(text.length, offset + 128 * 1024);
    if (end < text.length && /[\uD800-\uDBFF]/.test(text[end - 1])) end--;
    await callHost('result/chunk', text.slice(offset, end));
    offset = end;
  }
  return true;
}

// Each model gets independent adapters, credential selection and cancellation.
// Closing one lease must drain its stream without stalling unrelated requests.
const modelScopes = new Map();
async function closeModel(token) {
  const scope = modelScopes.get(token);
  if (!scope) return;
  modelScopes.delete(token);
  scope.lifetime.abort();
  await scope.tail;
  await scope.session.close();
}

async function modelRequest(operation, { token, input, credential }, signal, callHost) {
  if (operation === 'model/close') return closeModel(token);
  if (operation === 'model/open') {
    if (modelScopes.has(token) || input.desktop !== true) throw Error('Invalid model lease');
    const session = createModelSession(credential ?? undefined);
    const ready = session.handle('hello', input, callHost, signal);
    const scope = { session, lifetime: new AbortController(), tail: ready.catch(() => {}) };
    modelScopes.set(token, scope);
    try {
      await ready;
      signal.throwIfAborted();
      return true;
    } catch (error) {
      await closeModel(token);
      throw error;
    }
  }
  const scope = modelScopes.get(token);
  if (!scope || !['model/catalog', 'model/info', 'model/stream'].includes(operation)) {
    throw Error('Unavailable model lease');
  }
  const request = AbortSignal.any([scope.lifetime.signal, signal]);
  const task = scope.tail.then(async () => {
    request.throwIfAborted();
    return scope.session.handle(operation, input, callHost, request);
  });
  scope.tail = task.catch(() => {});
  return task;
}

const toolScopes = new Map();
async function closeToolScope(token) {
  const owner = toolScopes.get(token);
  if (!owner) return;
  toolScopes.delete(token);
  await owner.tail;
  await owner.tools.dispose();
}

function scopedRequest({ token, method, input, next }, signal, callHost) {
  const owner = toolScopes.get(token);
  if (!owner) throw Error('Expired tool scope');
  const task = owner.tail.then(async () => {
    signal.throwIfAborted();
    const invoke = async (op, args) => {
      try { return await owner.tools.handle(op, args, callHost); }
      catch (error) { throw Error(op + ': ' + error.message, { cause: error }); }
    };
    let result = await invoke(method, input);
    if (!next) return result;
    const parts = [];
    for (;;) {
      signal.throwIfAborted();
      if (typeof result?.part !== 'string' || typeof result.more !== 'boolean') throw Error('Invalid tool page');
      parts.push(result.part);
      if (!result.more) return replyInChunks(JSON.parse(parts.join('')), callHost, signal);
      result = await invoke(next, null);
    }
  });
  owner.tail = task.catch(() => {});
  return task;
}

await serveShared(async (operation, args, { signal, callHost }) => {
  if (operation === 'hello') return { dsh, cordis };
  if (operation.startsWith('model/')) return modelRequest(operation, args, signal, callHost);
  if (operation === 'scope/open') {
    if (toolScopes.has(args.token)) throw Error('Duplicate tool owner');
    const tools = createScopedTools(name => import(locked(name)), dsh, () => callFrame().ctx);
    toolScopes.set(args.token, { tools, tail: Promise.resolve() });
    return true;
  }
  if (operation === 'scope/request') return scopedRequest(args, signal, callHost);
  if (operation === 'scope/close') return closeToolScope(args.token);
  if (operation === 'profile/metadata') {
    return withProfile(args.token, async owner =>
      replyInChunks(await readProfileMetadata(owner, args), callHost, signal));
  }
  if (operation === 'profile/settings') return replyInChunks(await profileSettings(args), callHost, signal);
  if (operation === 'profile/inspect') return inspectProfile(args.grants);
  if (operation === 'profile/active') return changeGraph(() =>
    [...executions.keys()]);
  if (operation === 'profile/project') return projectProfile(args);
  if (operation === 'profile/turn') return inspectTurn(args);
  if (operation === 'profile/bindings') return scopedBindings(await inspectEntries(), args.grants);
  if (operation === 'profile/acquire') return changeGraph(() => acquireProfile(args, signal, callHost));
  if (operation === 'profile/release') return changeGraph(() => releaseProfile(args.token, callHost));
  if (operation === 'profile/subscribe') {
    await changeGraph(() => acquireProfile(args, signal, callHost, (ctx, resolve) => provideDeliveryServices(ctx, callHost, signal, resolve)));
    await callHost('profile/ready', null);
    signal.throwIfAborted();
    await new Promise(done => signal.addEventListener('abort', done, { once: true }));
    return;
  }
  if (operation === 'profile/input') {
    return withProfile(args.token, owner => {
      const channel = owner.scope?.channels.get(args.channel);
      if (!channel) throw Error('Closed remote stream');
      channel.push(args.item);
      return true;
    });
  }
  if (operation === 'profile/stream') {
    return withProfile(args.token, owner => streamRemote(owner, args, signal, callHost));
  }
  if (operation === 'profile/call' || operation === 'profile/config') {
    return withProfile(args.token, async owner => {
      const run = operation === 'profile/call' ? callRemote : prepareConfig;
      if (operation === 'profile/call' && args.withSignal) args.params.push(signal);
      return replyInChunks(await run(owner, args), callHost, signal);
    });
  }
  if (operation === 'schedule/request') {
    return withProfile(args.token, async owner => {
      if (!owner.bridge || !owner.services.includes('schedule')) throw Error('Schedule subscription unavailable');
      return replyInChunks(await scheduleRequest(owner, args.request, signal), callHost, signal);
    });
  }
  if (operation === 'tools/request') {
    return withProfile(args.token, async owner => {
      const request = args.request;
      if (!owner.services.includes('tools') || !owner.ids.includes('mcp-manager') ||
          request.includeSchedule || !['catalog', 'execute'].includes(request.operation)) {
        throw Error('Invalid tool request');
      }
      owner.dispatch ??= createMcpDispatch(owner.ctx, args.root, {
        registry: currentDesktop ? moduleUrl('dsh-tools') : undefined,
        scope: moduleUrl('dsh-scope'), pipeline: moduleUrl('dsh-tools/pipeline'), unscoped: true,
      });
      return replyInChunks(await owner.dispatch(request, signal), callHost, signal);
    });
  }
  if (operation === 'files/list' || operation === 'files/close') {
    return fileSearch(operation, args, signal);
  }
  if (operation === 'files/action') return fileAction(args, signal);
  if (operation === 'session/export') return exportSession(args, callHost, signal);
  throw Error('Unknown desktop Cordis operation');
}, async () => {
  await Promise.allSettled([...modelScopes.keys()].map(closeModel));
  await Promise.allSettled([...toolScopes.keys()].map(closeToolScope));
  for (const search of searches.values()) search.dispose();
  searches.clear();
  await disposeExecutions([...executions.keys()].reverse());
  for (const owner of profileUsers.values()) await owner.frame.dispose();
});

// EOF means Rust has released the last owner. All callbacks and Cordis
// disposers above have settled. Native PTY handles can otherwise keep the
// event loop alive and block admission of the next desktop profile.
process.exit(process.exitCode ?? 0);
