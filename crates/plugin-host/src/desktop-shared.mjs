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

await serveShared(async (operation, args, { signal, callHost }) => {
  if (operation === 'hello') return { dsh, cordis };
  if (operation === 'profile/inspect') return inspectProfile(args.grants);
  if (operation === 'profile/acquire') return changeGraph(() => acquireProfile(args, signal));
  if (operation === 'profile/release') return changeGraph(() => releaseProfile(args.token));
  if (operation === 'profile/subscribe') {
    await changeGraph(() => acquireProfile(args, signal, ctx => provideDeliveryServices(ctx, callHost, signal)));
    try {
      await callHost('profile/ready', null);
      signal.throwIfAborted();
      await new Promise(done => signal.addEventListener('abort', done, { once: true }));
    } finally {
      await changeGraph(() => releaseProfile(args.token));
    }
    return;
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
      owner.dispatch ??= createMcpDispatch(root, args.root, {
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
  for (const search of searches.values()) search.dispose();
  searches.clear();
  await root.fiber.dispose();
});
