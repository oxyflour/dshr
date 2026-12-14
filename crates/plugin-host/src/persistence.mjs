import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const protocol = 1;
const require = createRequire(resolve(process.argv[1], 'package.json'));
const release = require('@deepseek-ai/dsh/package.json').version;
const registryRelease = release === '0.3.0-rc.1';
if (!registryRelease && release !== '0.2.2-rc.5') throw Error('incorrect DSH release');
for (const name of ['dsh', 'dsh-session', 'dsh-session-persistence', 'dsh-session-persistence-jsonl']) {
  if (require(`@deepseek-ai/${name}/package.json`).version !== release) throw Error(`${name} requires ${release}`);
}
const cordis = require('@deepseek-ai/cordis/package.json').version;
if (cordis !== (registryRelease ? '4.2.0' : '4.1.0')) throw Error('incorrect Cordis release');

globalThis.console = new Console(process.stderr);
const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [abi, { default: Sessions, SessionId }, { SessionPersistenceNotFoundError }, persistence] =
  await Promise.all([load('cordis'), load('dsh-session'), load('dsh-session-persistence'),
    load('dsh-session-persistence-jsonl')]);
const ctx = callFrame().ctx;
const writers = new Map();
let mounted;
let projections;

function loadLocked(name) {
  if (require('@deepseek-ai/' + name + '/package.json').version !== release) {
    throw Error(name + ' requires ' + release);
  }
  return load(name);
}

function writer(id) {
  const handle = writers.get(id);
  if (!handle) throw Error(`no open write handle for session ${JSON.stringify(id)}`);
  return handle;
}

function checkWorkspace(header, expected) {
  if (expected !== null && (header.id !== expected.id || header.cwd !== expected.cwd)) {
    throw Error('session id or workspace does not match the stored header');
  }
}

async function snapshot(handle) {
  return { header: { type: 'session', ...handle.header }, events: (await handle.read()).events };
}

async function openWriter(store, { id, expected, create }) {
  if (expected !== null) {
    const metadata = await store.stat(SessionId(id));
    if (metadata !== undefined) checkWorkspace(metadata.header, expected);
  }
  let handle;
  try {
    try {
      handle = await store.open(SessionId(id), 'write');
    } catch (error) {
      if (create === null || !(error instanceof SessionPersistenceNotFoundError)) throw error;
      const { type: _physicalType, ...header } = create;
      handle = await store.create(header);
    }
    checkWorkspace(handle.header, expected);
    const result = await snapshot(handle);
    writers.set(id, handle);
    return result;
  } catch (error) {
    if (handle !== undefined) await handle.close();
    throw error;
  }
}

async function operation(name, args) {
  if (name === 'mount') {
    if (mounted !== undefined) throw Error('persistence backend is already mounted');
    if (registryRelease) await ctx.plugin((await loadLocked('dsh-session-data')).SessionDataService);
    await ctx.plugin(registryRelease ? (await loadLocked('dsh-session-store')).default : Sessions);
    const fiber = ctx.plugin(persistence, { root: args.root, compression: args.compression });
    await fiber;
    if (!ctx.get('sessionPersistence')) throw Error('original persistence package did not provide its service');
    mounted = fiber;
    return null;
  }
  if (mounted === undefined) throw Error('persistence backend is inactive');
  const store = ctx.sessionPersistence;
  switch (name) {
    case 'open-write': return openWriter(store, args);
    case 'create-seeded': {
      const { type: _physicalType, ...header } = args.header;
      const parentSource = registryRelease && header.parentSession != null
        ? { sessionId: header.parentSession, endSeq: args.cut, events: args.events } : undefined;
      const handle = await store.create(header, { inheritedEventCount: args.cut, parentSource });
      try {
        if (!parentSource) await handle.append(args.events);
        writers.set(header.id, handle);
        return null;
      } catch (error) {
        await handle.close();
        throw error;
      }
    }
    case 'read': {
      const handle = await store.open(SessionId(args.id), 'read');
      try {
        checkWorkspace(handle.header, args.expected);
        return await snapshot(handle);
      } finally {
        await handle.close();
      }
    }
    case 'projections': {
      const handle = await store.open(SessionId(args.id), 'read');
      try {
        checkWorkspace(handle.header, args.expected);
        projections ??= mountSessionProjections(ctx, loadLocked);
        const registry = await projections;
        const { events, eventState } = await handle.read();
        if (registryRelease) {
          const { ReadonlyArraySessionData } = await loadLocked('dsh-session-data');
          const { checkSessionLog } = await loadLocked('dsh-session');
          const log = checkSessionLog(handle.header.id, handle.header, events, handle.inheritedEventCount, eventState);
          return registry.getProjections(new ReadonlyArraySessionData(log, ctx.sessionData));
        }
        return registry.restore({}, events, 0, handle.header, handle.inheritedEventCount).snapshot;
      } finally {
        await handle.close();
      }
    }
    case 'append':
      await writer(args.id).append(args.events);
      return null;
    case 'flush':
      await writer(args.id).flush();
      return null;
    case 'close': {
      const handle = writers.get(args.id);
      writers.delete(args.id);
      await handle?.close();
      return null;
    }
    case 'stat': return await store.stat(SessionId(args.id)) ?? null;
    case 'list': return await store.list();
    default: throw Error('unsupported persistence operation');
  }
}

const chunkLength = 512 * 1024;
let requestParts = [];
let responseText;
let responseOffset = 0;

function nextPage() {
  if (responseText === undefined) throw Error('no persistence response is active');
  let end = Math.min(responseOffset + chunkLength, responseText.length);
  if (end < responseText.length) {
    const previous = responseText.charCodeAt(end - 1);
    if (previous >= 0xd800 && previous <= 0xdbff) end--;
  }
  const part = responseText.slice(responseOffset, end);
  const more = end < responseText.length;
  responseOffset = end;
  if (!more) responseText = undefined;
  return { part, more };
}

async function dispatch(name, args) {
  if (name === 'hello') return { dsh: release, cordis };
  if (name === 'response-next') return nextPage();
  if (responseText !== undefined) throw Error('previous response has not been collected');
  if (name === 'request-part') {
    if (typeof args !== 'string') throw Error('invalid persistence request part');
    requestParts.push(args);
    return null;
  }
  if (name === 'request-commit') {
    const parts = requestParts;
    requestParts = [];
    name = args;
    args = JSON.parse(parts.join(''));
  } else if (requestParts.length !== 0) {
    throw Error('previous persistence request has not been committed');
  }
  responseText = JSON.stringify(await operation(name, args));
  responseOffset = 0;
  return nextPage();
}

const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
try {
  for await (const line of input) {
    const request = JSON.parse(line);
    if (request.protocol !== protocol || !Number.isSafeInteger(request.id)) throw Error('invalid host protocol');
    const reply = { protocol, id: request.id };
    try {
      reply.result = await dispatch(request.operation, request.args);
      reply.ok = true;
    } catch (error) {
      reply.ok = false;
      const causes = [];
      for (let cause = error; cause instanceof Error && causes.length < 4; cause = cause.cause) {
        causes.push(cause.message);
      }
      reply.error = causes.length === 0 ? String(error) : causes.join('. ');
      reply.errorCode = error?.code ?? error?.name ?? null;
    }
    process.stdout.write(`${JSON.stringify(reply)}\n`);
  }
} finally {
  try {
    await mounted?.dispose();
  } finally {
    await ctx.fiber.dispose();
  }
}
