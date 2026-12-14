import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const installation = resolve(process.argv[1]);
const require = createRequire(join(installation, 'package.json'));
const release = require('@deepseek-ai/dsh/package.json').version;
const registryRelease = release === '0.3.0-rc.1';
if (!registryRelease && release !== '0.2.2-rc.5') throw Error('incorrect DSH release');
const cordis = registryRelease ? '4.2.0' : '4.1.0';
const desktopArchive = dirname(installation);
if (basename(desktopArchive) === 'app.asar') {
  const desktop = require(join(desktopArchive, 'package.json'));
  if (desktop.name !== '@deepseek-ai/dsh-desktop' || desktop.version !== release
    || desktop.dshBuildCommit !== (registryRelease ? '644b8bfaad077cfdef8e12e9a99185faddc444bc' : '3f85d888b1297107937d9bd5b853f7e733e179a4')) {
    throw Error(`The session query worker requires the locked Desktop ${release} build`);
  }
}
function checkVersion(name, version = release) {
  if (require('@deepseek-ai/' + name + '/package.json').version !== version) {
    throw Error(name + ' requires ' + version);
  }
}
function load(name) {
  checkVersion(name, name === 'cordis' ? cordis : release);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
}
checkVersion('dsh');
checkVersion('dsh-session-query');
const abi = await load('cordis');
const { default: Sessions } = await load(registryRelease ? 'dsh-session-store' : 'dsh-session');
const ctx = callFrame().ctx;
let active;
let enabled = false;
let result;
let referenceModule;

async function prepareReferences({ sessionId, messages }) {
  if (!referenceModule) {
    const module = await load('dsh-session-reference');
    ctx.provide('llm', {
      async resolveModelInfo() {
        return Number.isSafeInteger(active?.contextWindow)
          ? { context: { contextWindow: active.contextWindow } } : {};
      },
    });
    if (active.referenceSpill) ctx.provide('spillStore', {
      saveText({ owner, suggestedName, content }) {
        const request = active;
        if (!request?.referenceSpill) throw Error('reference spill is unavailable');
        const save = request.spillTail.then(async () => {
          await request.callHost('reference/save-start', { owner, suggestedName });
          for (let offset = 0; offset < content.length;) {
            let end = Math.min(offset + 256 * 1024, content.length);
            const unit = content.charCodeAt(end - 1);
            if (end < content.length && unit >= 0xd800 && unit <= 0xdbff) end--;
            await request.callHost('reference/save-part', content.slice(offset, end));
            offset = end;
          }
          const response = await request.callHost('reference/save-finish', null);
          if (!response.saved) throw Error('reference snapshot could not be saved');
          return response.reference;
        });
        request.spillTail = save.catch(() => {});
        return save;
      },
    });
    await ctx.plugin(module.SessionReferenceResolver);
    referenceModule = module;
  }
  const agent = { id: sessionId, session: { id: sessionId } };
  const resolver = ctx.sessionReferenceResolver;
  return (await Promise.all(messages.map(async message => {
    if (message.source.kind !== 'user') return [message];
    const references = [];
    const content = message.content.map(block => {
      if (block.type !== 'text') return block;
      const parsed = referenceModule.parseSessionReferenceText(block.text);
      references.push(...parsed.references);
      return { ...block, text: parsed.text };
    });
    if (references.length === 0) return [message];
    const prepared = await resolver.prepare(agent, content, references, {});
    return [{ ...message, content: prepared.content }, prepared.additionalContext];
  }))).flat();
}

async function nativeCall(operation, sessionId, signal) {
  const request = active;
  if (!request) throw Error('native persistence callback outside a query');
  const pending = request.tail.then(async () => {
    signal?.throwIfAborted();
    let page = await request.callHost('catalog/read', { operation, sessionId });
    const chunks = [page.part];
    while (page.more) {
      page = await request.callHost('catalog/next', null);
      chunks.push(page.part);
    }
    signal?.throwIfAborted();
    const response = JSON.parse(chunks.join(''));
    if (response.error) {
      const error = new Error(response.error.message);
      error.name = response.error.name;
      throw error;
    }
    return response.value;
  });
  request.tail = pending.catch(() => {});
  return pending;
}

function provideNativePersistence() {
  ctx.provide('sessionPersistence', {
    identity: Symbol('Rust session persistence'),
    list: (options) => nativeCall('list', undefined, options?.signal),
    async stat(id, options) {
      return (await nativeCall('stat', id, options?.signal)) ?? undefined;
    },
    async open(id, mode, options) {
      if (mode !== 'read') throw Error('session queries can only open read handles');
      const { header, events, inheritedEventCount } = await nativeCall('read', id, options?.signal);
      let closed = false;
      return {
        header, inheritedEventCount, mode,
        async read(start = 0, end, opts) {
          opts?.signal?.throwIfAborted();
          if (closed) throw Error('query history handle is closed');
          return { events: events.slice(start, end), eventState: 'detached' };
        },
        async close() { closed = true; },
      };
    },
  });
}

async function activate({ config, original }) {
  if (enabled) throw Error('session query is already mounted');
  if (registryRelease) {
    await ctx.plugin((await load('dsh-session-data-persisted')).default);
    await ctx.plugin((await load('dsh-session-projection')).default);
  }
  await ctx.plugin(Sessions);
  if (original) {
    checkVersion('dsh-session-persistence');
    const persistence = await load('dsh-session-persistence-jsonl');
    await ctx.plugin(persistence.default ?? persistence, original);
  } else {
    provideNativePersistence();
  }
  const { default: Query } = await load('dsh-session-query-sqlite');
  await ctx.plugin(Query, config);
  if (!ctx.get('sessionQuery')) throw Error('the original session-query package did not activate');
  enabled = true;
  return null;
}

const methods = new Map([
  ['listSessions', 0], ['filterSessions', 1], ['readSession', 1], ['readTitle', 1],
  ['readTitleSnapshot', 1], ['readTitleSnapshots', 1], ['listEvents', 1], ['filterEvents', 2],
  ['readSurface', 1], ['traceSession', 1], ['traceEvent', 1], ['readEvent', 1],
  ['searchSessions', 1], ['searchEvents', 1],
  ['prepareReferences', 1],
]);

function describeError(error) {
  return { name: error?.name ?? 'Error', code: error?.code, message: error?.message ?? String(error) };
}

async function execute(request, callHost) {
  if (!enabled || active || result) throw Error('session query is not ready for a new request');
  const { op, args = [] } = request ?? {};
  const count = methods.get(op);
  if (count === undefined || !Array.isArray(args) || args.length !== count) {
    return {
      ok: false,
      error: { name: 'QueryRequestError', code: 'INVALID_QUERY_REQUEST', message: 'unknown query or incorrect argument count' },
    };
  }
  active = { callHost, tail: Promise.resolve() };
  try {
    if (op === 'prepareReferences') {
      active.contextWindow = args[0].contextWindow;
      active.referenceSpill = args[0].spill === true;
      active.spillTail = Promise.resolve();
      return { ok: true, result: await prepareReferences(args[0]) };
    }
    const query = ctx.sessionQuery;
    return { ok: true, result: (await Reflect.apply(query[op], query, args)) ?? null };
  } catch (error) {
    return { ok: false, error: describeError(error) };
  } finally {
    await Promise.all([active.tail, active.spillTail]);
    active = undefined;
  }
}

function nextPage() {
  if (!result) throw Error('no session query reply to collect');
  const { text, offset } = result;
  let end = Math.min(offset + 256 * 1024, text.length);
  if (end < text.length) {
    const unit = text.charCodeAt(end - 1);
    if (unit >= 0xd800 && unit <= 0xdbff) end--;
  }
  const more = end < text.length;
  result = more ? { text, offset: end } : undefined;
  return { part: text.slice(offset, end), more };
}

async function dispatch(operation, args, callHost) {
  switch (operation) {
    case 'hello': return { dsh: release, cordis };
    case 'query/activate': return activate(args);
    case 'query/execute': {
      const value = await execute(args, callHost);
      const text = JSON.stringify(value, (_, item) => item instanceof Error ? describeError(item) : item);
      result = { text, offset: 0 };
      return nextPage();
    }
    case 'response-next': return nextPage();
    default: throw Error('unsupported session query executor operation');
  }
}

await serveExecutor(dispatch, () => ctx.fiber.dispose());
