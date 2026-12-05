// Mount the locked provider only for a single title operation.
export async function withTitleProvider(context, loadDsh, session, settings, disposeFibers, run) {
  const [llm, apiKey, provider] = await Promise.all([
    loadDsh('dsh-llm'), loadDsh('dsh-llm-deepseek-api-key'),
    loadDsh(settings.allPrompts ? 'dsh-session-title-all-prompts-llm' : 'dsh-session-title-first-prompt-llm'),
  ]);
  const fibers = [];
  try {
    for (const [plugin, config] of [[llm.default], [apiKey, settings.llm], [provider, settings.title]]) {
      const fiber = context.plugin(plugin, config);
      fibers.push(fiber);
      await fiber;
    }
    const off = context.on('llm/stream', (options, next) => {
      if (options.purpose !== 'session-title' || options.sessionId !== session.id) return next();
      return (async function* () {
        if (!await context.sessions.flush(session)) throw Error('title audit checkpoint was not accepted');
        yield* next();
      })();
    });
    try {
      return await run();
    } finally {
      await off();
    }
  } finally {
    await disposeFibers(fibers);
  }
}
