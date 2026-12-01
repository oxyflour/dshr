import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setImmediate } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

const [installDirectory] = process.argv.slice(2);
assert.ok(installDirectory, 'pass the directory containing the DSH npm installation');
const upstream = createRequire(resolve(installDirectory, 'package.json'));
const release = '0.2.2-rc.5';
const packages = {
  '@deepseek-ai/dsh': release,
  '@deepseek-ai/cordis': '4.1.0',
  '@deepseek-ai/dsh-session': release,
  '@deepseek-ai/dsh-session-projection': release,
  '@deepseek-ai/dsh-agent': release,
  '@deepseek-ai/dsh-session-title': release,
};

for (const [name, version] of Object.entries(packages)) {
  assert.equal(upstream(`${name}/package.json`).version, version, name);
}

const load = (name) => import(pathToFileURL(upstream.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore }, { default: Projections },
  { default: Agents }, { default: SessionTitle }] = await Promise.all([
  load('cordis'), load('dsh-session'), load('dsh-session-projection'), load('dsh-agent'),
  load('dsh-session-title'),
]);

const config = { fallbackMaxWords: 5, fallbackMaxBytes: 40, maxTitleBytes: 80 };
const context = new Context();
const titleEvents = [];

function appendMessage(session, text) {
  session.append('user/message', {
    role: 'user', content: [{ type: 'text', text }], source: { kind: 'user' },
  }, { surfaceOp: 'append' });
}

async function verify(titleInput) {
  const titleFiber = context.plugin(SessionTitle, config);
  assert.deepEqual(SessionTitle.inject, ['sessions', 'sessionProjections', 'agents']);
  assert.equal(context.get('sessionTitle'), undefined);
  await context.plugin(SessionStore);
  await context.plugin(Projections);
  assert.equal(context.get('sessionTitle'), undefined, 'agents injection is pending');
  await context.plugin(Agents);
  await titleFiber;
  const service = context.get('sessionTitle');
  assert.ok(service, 'original package should activate after required services are available');

  // Inspect the pinned Cordis runtime to identify the plugin's own middleware.
  const streamHooks = () => context.events._hooks['llm/stream'] ?? [];
  const titleMiddleware = streamHooks().find(({ ctx }) => ctx.fiber.uid === titleFiber.uid);
  assert.ok(titleMiddleware);
  const localStream = { async *[Symbol.asyncIterator]() {} };
  let nextCalls = 0;
  const returnedStream = context.waterfall('llm/stream', {}, () => {
    nextCalls += 1;
    return localStream;
  });
  assert.equal(returnedStream, localStream);
  assert.equal(nextCalls, 1);

  context.on('session/event', (session, event) => {
    if (event.type === 'session/title') {
      titleEvents.push({ sessionId: session.id, seq: event.seq, source: event.data.source.kind });
    }
  });

  const session = context.sessions.create('m01-title');
  appendMessage(session, 'Local fallback from upstream title service');
  await setImmediate();
  const fallback = service.get(session);
  assert.equal(fallback?.title, 'Local fallback from upstream title');
  assert.equal(fallback?.source.kind, 'fallback');
  assert.deepEqual(titleEvents.map(({ source }) => source), ['fallback']);

  assert.throws(() => service.rename({ id: session.id }, titleInput), /not live/);
  const renamed = service.rename(session, titleInput);
  assert.equal(renamed.source.kind, 'user');
  assert.deepEqual(service.get(session), renamed);
  assert.deepEqual(titleEvents.map(({ source }) => source), ['fallback', 'user']);
  assert.equal(context.sessionProjections.snapshot(session).values.title, renamed.title);

  await titleFiber.dispose();
  assert.equal(context.get('sessionTitle'), undefined);
  assert.equal(streamHooks().includes(titleMiddleware), false);
  assert.throws(() => service.rename(session, 'after unload'), /disposed|inactive/i);
  assert.equal(Object.hasOwn(context.sessionProjections.snapshot(session).values, 'title'), false);
  const afterUnload = context.sessions.create('m01-after-unload');
  appendMessage(afterUnload, 'No automatic title while unloaded');
  await setImmediate();
  assert.deepEqual(titleEvents.map(({ source }) => source), ['fallback', 'user']);

  const reloaded = context.plugin(SessionTitle, config);
  await reloaded;
  assert.equal(context.get('sessionTitle')?.get(session)?.title, renamed.title);
  const newSession = context.sessions.create('m01-reloaded');
  appendMessage(newSession, 'Reloaded title fires only once');
  await setImmediate();
  assert.deepEqual(titleEvents.map(({ source }) => source), ['fallback', 'user', 'fallback']);
  assert.equal(titleEvents.at(-1).sessionId, newSession.id);
  await reloaded.dispose();

  return {
    packages, node: process.versions.node, platform: `${process.platform}-${process.arch}`,
    pendingWithoutAgents: true, loaded: true, fallback: fallback.title, renamed: renamed.title,
    rejectedLookalikeSession: true, llmStreamNextCalls: nextCalls, llmStreamHookRemoved: true,
    unloaded: true, projectionRemoved: true,
    titleEvents, reloaded: true,
  };
}

try {
  const input = createInterface({ input: process.stdin });
  for await (const line of input) {
    const { title, ...request } = JSON.parse(line);
    assert.deepEqual(request, { id: 1, op: 'verify-session-title' });
    assert.equal(typeof title, 'string');
    const result = await verify(title);
    console.log(JSON.stringify({ id: request.id, ...result }));
    break;
  }
} finally {
  await context.fiber.dispose();
}
