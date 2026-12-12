import { AsyncLocalStorage } from 'node:async_hooks';

const ready = Promise.withResolvers();
const callerPreset = new AsyncLocalStorage();
let dispatch, response, storage;
function page() {
  let end = Math.min(128 * 1024, response.length);
  if (end < response.length && /[\uD800-\uDBFF]/.test(response[end - 1])) end--;
  const part = response.slice(0, end);
  response = response.slice(end);
  return { part, more: response.length !== 0 };
}

async function mount(call, signal) {
  const request = (sessionId, request) => call('schedule', { sessionId, request });
  const plugin = async (name, config = {}) => {
    const module = await import(moduleUrl(name));
    await root.plugin(module.default ?? module, config);
  };
  for (const name of ['dsh-storage', 'dsh-system-prompt', 'dsh-tools', 'dsh-tool-executor-native', 'dsh-tool-call-timeout-policy']) {
    await plugin(name);
  }
  await plugin('dsh-storage-json', { root: storage });
  await plugin('dsh-storage-domain', { backend: 'json' });

  // No live JS Agent or Session. Only the private delivery handles from
  // mountSchedule can acknowledge a flush, title change or reservation.
  const unsupported = () => { throw Error('Expected a Rust schedule delivery handle'); };
  root.provide('agents', { get: () => undefined, withoutInitiator: job => callerPreset.exit(job) });
  root.provide('sessions', { flush: unsupported });
  root.provide('sessionController', { create: unsupported, resolveAgent: unsupported });
  root.provide('sessionTitle', { get: unsupported, rename: unsupported, config: { maxTitleBytes: 80 } });
  root.provide('agentPresets', {
    composedPreset: () => callerPreset.getStore(),
    resolve(id = 'standard') {
      return ['standard', 'minimal', 'cordis', 'ptc'].includes(id) ? { id } : { broken: 'Unknown schedule preset' };
    },
  });
  root.provide('sessionPersistence', {
    async stat(id, { signal } = {}) {
      const result = await request(id, { kind: 'target' });
      signal?.throwIfAborted();
      if (result === 'workspaceArchived') throw Error('自动化任务目标会话已归档');
      if (result?.scheduleTarget) return result.scheduleTarget;
      if (result?.scheduleTarget === null || result === 'workspaceNotFound') return undefined;
      throw Error('读取自动化任务目标失败');
    },
  });
  root.effect(() => mountSchedule(root, request, signal, moduleUrl('dsh-session-persistence')), 'Rust schedule delivery');
  root.on('schedule/changed', () => {
    if (!signal.aborted) void call('changed', null).catch(() => {});
  });
  await plugin('dsh-schedule');
  await plugin('dsh-tool-schedule');
  dispatch = createMcpDispatch(root, undefined, {
    scope: moduleUrl('dsh-scope'), pipeline: moduleUrl('dsh-tools/pipeline'), unscoped: true,
  });
}

async function handle(args, signal) {
  switch (args.operation) {
    case 'active': return (await root.schedule.catalog()).some(task => task.status === 'active' || task.executionActive === true);
    case 'tasks': return { ok: true, value: await root.schedule.catalog() };
    case 'view': return { ok: true, value: await root.schedule.view({ id: args.id }) };
    case 'delete': return { ok: true, value: await root.schedule.edit({ id: args.id, action: 'delete' }) };
    case 'schedule-archive-activity':
    case 'schedule-archive-stop': return dispatch(args, signal);
    case 'catalog':
    case 'execute':
      if (!args.includeSchedule || !['standard', 'cordis', 'ptc'].includes(args.preset ?? 'standard')) break;
      return callerPreset.run(args.preset ?? 'standard', () => dispatch({ ...args, onlySchedule: true }, signal));
  }
  throw Error('Invalid schedule request');
}

await serveExecutor(async (operation, args, call, signal) => {
  if (operation === 'hello') {
    storage = args.storage;
    return { dsh, cordis };
  }
  if (operation === 'schedule/listen') {
    try {
      await mount(call, signal);
      ready.resolve(true);
      signal.throwIfAborted();
      await new Promise(done => signal.addEventListener('abort', done, { once: true }));
    } finally {
      ready.resolve(false);
    }
    return;
  }
  if (operation === 'schedule/next') return page();
  if (operation !== 'schedule/request' || !(await ready.promise)) throw Error('Schedule service unavailable');
  signal.throwIfAborted();
  response = JSON.stringify(await handle(args, signal) ?? null);
  return page();
}, () => root.fiber.dispose(), operation => operation);
