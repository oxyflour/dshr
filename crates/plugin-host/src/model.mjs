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

async function open({ provider, model, profile, credentials, account, desktop, baseUrl, profiles, inherited }) {
  const [llm, launch] = await Promise.all(['dsh-llm', 'dsh-launch-environment']
    .map(name => import(locked(name))));
  const values = inherited ?? (credential === undefined || account !== null ? {} : { [profile.apiKeyEnv]: credential });
  let environment = launch.createLaunchEnvironmentSnapshot([{ source: 'process', values }]);
  if (desktop) {
    const manifest = require(resolve(process.argv[1], '../package.json'));
    if (manifest.version !== dsh || manifest.dshBuildCommit !== '3f85d888b1297107937d9bd5b853f7e733e179a4') {
      throw Error('The model worker requires the locked Desktop release');
    }
    const { loadLayeredEnv } = await import(locked('dsh-app-boot'));
    const cwd = resolve(process.env.DSH_HOME, 'profiles/desktop');
    const original = loadLayeredEnv('dshr', cwd, () => {});
    if (baseUrl !== null) values.DEEPSEEK_BASE_URL = baseUrl;
    const selected = launch.createLaunchEnvironmentSnapshot([{ source: 'process', values }]);
    environment = {
      get: name => selected.get(name) ?? original.get(name),
      getFrom: (name, sources) => selected.getFrom(name, sources) ?? original.getFrom(name, sources),
    };
  }
  root.provide(launch.DSH_LAUNCH_ENVIRONMENT_KEY, environment);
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
  }
  const providers = profiles ?? (accountRoute ? {} : { [provider]: profile });
  if (Object.keys(providers).length > 0) {
    const pi = await import(locked('dsh-llm-pi-ai'));
    await root.plugin(pi, { providers });
  }
  route = { provider, model, desktop };
  assemblerType = llm.BlockAssembler;
}

async function catalog() {
  const groups = await Promise.all(root.llm.listProviders().map(async provider => {
    try {
      const models = await Promise.all((await root.llm.listModels(provider.id)).map(async model => {
        const { reasoning } = await root.llm.resolveModelInfo(provider.id, model.id);
        return { id: model.id, name: model.name ?? model.id, reasoning };
      }));
      return { id: provider.id, name: provider.name, models };
    } catch {
      return null;
    }
  }));
  return groups.filter(group => group?.models.length);
}

function failed(finish, failure) {
  const code = typeof failure?.code === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/.test(failure.code)
    ? failure.code : 'PROVIDER_FAILED';
  const status = failure?.status;
  return { finish, code, ...(Number.isSafeInteger(status) && status >= 100 && status <= 599 && { status }) };
}

async function stream({ messages, tools, sessionId, reasoningEffort, maxTokens, liveToolArguments }, callHost, signal) {
  const assembled = new assemblerType();
  const order = new Map();
  const abort = new AbortController();
  const requestSignal = signal ? AbortSignal.any([abort.signal, signal]) : abort.signal;
  try {
    const controls = { ...route };
    if (reasoningEffort != null) controls.reasoningEffort = reasoningEffort;
    if (maxTokens != null) controls.maxTokens = maxTokens;
    const request = { messages, tools, signal: requestSignal };
    if (sessionId != null) request.sessionId = sessionId;
    let flow;
    if (accountRoute) {
      // The listing, admissible model and request settings belong to the same original adapter call.
      try {
        const prepared = await root.llm.prepareCall(controls, requestSignal);
        flow = prepared.stream({ ...request, ...prepared.config });
      } catch (error) {
        return failed('error', error?.failure ?? error);
      }
    } else {
      flow = root.llm.stream({ ...request, ...controls });
    }
    await sendModelDeltas(flow, abort, callHost, chunk => {
      assembled.push(chunk);
      if (chunk.type === 'block-start') order.set(chunk.index, chunk.blockType);
      if (chunk.type === 'text-delta' || chunk.type === 'reasoning-delta') {
        return { index: chunk.index, type: chunk.type, text: chunk.text };
      } else if (liveToolArguments && chunk.type === 'tool-call-delta') {
        const { type, index, id, name, argumentsDelta } = chunk;
        return { type, index, id, name, argumentsDelta };
      } else if (liveToolArguments && chunk.type === 'block-end' && chunk.block.type === 'tool-call') {
        const { id, name, arguments: input } = chunk.block;
        return { type: chunk.type, index: chunk.index, block: { id, name, arguments: input } };
      }
    });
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

async function handle(operation, args, callHost, signal) {
  try {
    switch (operation) {
      case 'hello':
        await open(args);
        return { dsh, cordis };
      case 'model/info': {
        if (route.desktop && !(await root.llm.listModels(route.provider)).some(({ id }) => id === route.model)) {
          return { unavailable: true };
        }
        const { context, defaultMaxTokens, reasoning, systemPromptUpdate } = await root.llm.resolveModelInfo(route.provider, route.model);
        return { contextWindow: context?.contextWindow, defaultMaxTokens, reasoning, systemPromptUpdate };
      }
      case 'model/stream': return await stream(args, callHost, signal);
      case 'model/catalog': return await catalog();
      default: throw Error('unsupported model worker operation');
    }
  } catch {
    // SDK or configuration errors can contain the outbound request and its headers.
    throw Error(`locked model worker failed during ${operation}`);
  }
}

await serveExecutor(handle, () => root.fiber.dispose(), operation =>
  operation === 'model/stream' ? 'stream' : 'control');
