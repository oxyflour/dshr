import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const release = '0.2.2-rc.5';
const cordis = '4.1.0';
const require = createRequire(resolve(process.argv[1], 'package.json'));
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
const { Context } = await load('cordis');
const { default: Sessions } = await load('dsh-session');
const ctx = new Context();
let active;
let enabled = false;
let result;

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
    const query = ctx.sessionQuery;
    return { ok: true, result: (await Reflect.apply(query[op], query, args)) ?? null };
  } catch (error) {
    return { ok: false, error: describeError(error) };
  } finally {
    await active.tail;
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
