const WEB_SEARCH_AUDIT = 'web/deepseek-search-llm-request';

async function mountWebAuth(context, load, { environment, officialRoute }) {
  if (environment != null) {
    const { createLaunchEnvironmentSnapshot } = await load('dsh-launch-environment');
    context.provide('launchEnvironment', createLaunchEnvironmentSnapshot([{ source: 'process', values: environment }]));
  }
  await context.plugin((await load('dsh-deepseek-auth')).default);
  if (officialRoute != null) {
    await context.plugin((await load('dsh-llm')).default);
    await context.plugin(await load('dsh-llm-deepseek-api-key'), officialRoute.config ?? {});
  }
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
