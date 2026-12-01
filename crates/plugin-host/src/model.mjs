import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const dsh = '0.2.2-rc.5', cordis = '4.1.0';
const require = createRequire(resolve(process.argv[1], 'package.json'));
function locked(name, version = dsh) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg + '/package.json').version !== version) throw Error(`${name} requires ${version}`);
  return pathToFileURL(require.resolve(pkg));
}
if (require('@deepseek-ai/dsh/package.json').version !== dsh) throw Error('incorrect DSH release');
const credential = process.env.DSHR_MODEL_CREDENTIAL;
delete process.env.DSHR_MODEL_CREDENTIAL;
globalThis.console = new Console(process.stderr);
const { Context } = await import(locked('cordis', cordis));
const root = new Context();
let route;
let assemblerType;
let accountRoute;

async function open({ provider, model, profile, credentials, account }) {
  const [llm, launch] = await Promise.all(['dsh-llm', 'dsh-launch-environment']
    .map(name => import(locked(name))));
  const values = credential === undefined || account !== null ? {} : { [profile.apiKeyEnv]: credential };
  root.provide(launch.DSH_LAUNCH_ENVIRONMENT_KEY,
    launch.createLaunchEnvironmentSnapshot([{ source: 'process', values }]));
  await root.plugin(llm.default);
  if (credentials !== null) {
    const local = await import(locked('dsh-credentials-local'));
    await root.plugin(local.default, credentials);
  }
  accountRoute = account !== null;
  if (accountRoute) {
    const [authorization, service, adapter] = await Promise.all(
      ['dsh-authorization', 'dsh-deepseek-account', 'dsh-llm-deepseek-account'].map(name => import(locked(name))));
    locked('dsh-llm-deepseek');
    await root.plugin(authorization.default, account.authorization ?? {});
    await root.plugin(service.default, account.config ?? {});
    await root.plugin(adapter, profile ?? {});
  } else {
    const pi = await import(locked('dsh-llm-pi-ai'));
    await root.plugin(pi, { providers: { [provider]: profile } });
  }
  route = { provider, model };
  assemblerType = llm.BlockAssembler;
}

function failed(finish, failure) {
  const code = typeof failure?.code === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/.test(failure.code)
    ? failure.code : 'PROVIDER_FAILED';
  const status = failure?.status;
  return { finish, code, ...(Number.isSafeInteger(status) && status >= 100 && status <= 599 && { status }) };
}

async function stream({ messages, tools, sessionId, reasoningEffort, maxTokens }, callHost) {
  const assembled = new assemblerType();
  const order = new Map();
  const abort = new AbortController();
  try {
    const controls = { ...route };
    if (reasoningEffort != null) controls.reasoningEffort = reasoningEffort;
    if (maxTokens != null) controls.maxTokens = maxTokens;
    const request = { messages, tools, signal: abort.signal };
    if (sessionId != null) request.sessionId = sessionId;
    let flow;
    if (accountRoute) {
      // The listing, admissible model and request settings belong to the same original adapter call.
      try {
        const prepared = await root.llm.prepareCall(controls, abort.signal);
        flow = prepared.stream({ ...request, ...prepared.config });
      } catch (error) {
        return failed('error', error?.failure ?? error);
      }
    } else {
      flow = root.llm.stream({ ...request, ...controls });
    }
    for await (const chunk of flow) {
      assembled.push(chunk);
      if (chunk.type === 'block-start') order.set(chunk.index, chunk.blockType);
      if (chunk.type === 'text-delta' || chunk.type === 'reasoning-delta') {
        await callHost('model/delta', { index: chunk.index, type: chunk.type, text: chunk.text });
      }
    }
    const { kind, failure } = assembled.finish;
    if (!['stop', 'tool-calls', 'max-tokens'].includes(kind)) {
      return failed(kind, failure);
    }
    const indexes = [...order].filter(([, type]) => kind !== 'max-tokens' || type !== 'tool-call');
    const blocks = assembled.blocks().map((block, position) => {
      const [index, type] = indexes[position] ?? [];
      if (type !== block.type) throw Error('model blocks do not match the streamed order');
      return block.type === 'tool-call' ? block : { type, index };
    });
    if (blocks.length !== indexes.length) throw Error('incomplete model block order');
    const usage = assembled.usage;
    const total = usage === undefined ? undefined : (usage.totalTokens ??
      usage.inputTokens + usage.outputTokens + (usage.cacheReadTokens ?? 0) + (usage.cacheWriteTokens ?? 0));
    return { finish: kind, blocks, usage: usage && { ...usage, totalTokens: total }, replayState: assembled.replayState };
  } finally {
    abort.abort();
  }
}

async function handle(operation, args, callHost) {
  try {
    switch (operation) {
      case 'hello':
        await open(args);
        return { dsh, cordis };
      case 'model/info': {
        const { context, defaultMaxTokens, reasoning, systemPromptUpdate } = await root.llm.resolveModelInfo(route.provider, route.model);
        return { contextWindow: context?.contextWindow, defaultMaxTokens, reasoning, systemPromptUpdate };
      }
      case 'model/stream': return await stream(args, callHost);
      default: throw Error('unsupported model worker operation');
    }
  } catch {
    // SDK or configuration errors can contain the outbound request and its headers.
    throw Error(`locked model worker failed during ${operation}`);
  }
}

await serveExecutor(handle, () => root.fiber.dispose());
