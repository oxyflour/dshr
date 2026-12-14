const WEB_SEARCH_AUDIT = 'web/deepseek-search-llm-request';

async function mountWebAuth(context, load, { environment, officialRoute }) {
  if (environment != null) {
    const { createLaunchEnvironmentSnapshot } = await load('dsh-launch-environment');
    context.provide('launchEnvironment', createLaunchEnvironmentSnapshot([{ source: 'process', values: environment }]));
  }
  if (load.registryRelease) {
    await context.plugin((await load('dsh-deepseek-auth')).default);
    if (officialRoute != null) {
      await context.plugin((await load('dsh-llm')).default);
      await context.plugin(await load('dsh-llm-deepseek-api-key'), officialRoute.config ?? {});
    }
    return;
  }
  if (officialRoute == null) return;
  const { Config } = await load('dsh-llm-deepseek-api-key');
  const provider = 'deepseek-official';
  // The Web provider resolves the active model route's endpoint and reference through its original registry lookup.
  await context.plugin({ Config, apply(ctx) {
    const fiber = ctx.fiber;
    ctx.provide('llm', {
      listProviders: () => [{ id: provider }],
      listConfigurableProviders: () => [{ provider, settingsPath: [], settingsNs: 'llm-deepseek' }],
    });
    ctx.provide('loader', { entries: () => [{
      fiber, options: { id: 'llm-deepseek', name: '@deepseek-ai/dsh-llm-deepseek-api-key' },
    }] });
  } }, officialRoute.config ?? undefined);
}

function needsWebAudit(call, init, policy) {
  if (call.audits.length) return true;
  if (call.name !== 'web_search') return false;
  if (policy === 'always') return true;
  if (policy !== 'messages' || typeof init?.body !== 'string') return false;
  // The two bundled search providers have distinct request contracts. The Search API does not emit a Messages audit.
  try {
    return JSON.parse(init.body)?.tools?.some(tool => tool.type === 'web_search_20250305') === true;
  } catch {
    return false;
  }
}
