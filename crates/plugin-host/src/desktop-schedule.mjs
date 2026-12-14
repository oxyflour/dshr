import { AsyncLocalStorage } from 'node:async_hooks';

const callerPreset = new AsyncLocalStorage();

function provideDeliveryServices(ctx, call, signal, resolve) {
  const request = (sessionId, request) => call('schedule', { sessionId, request });
  // No live JS Agent or Session. Only the private delivery handles from
  // mountSchedule can acknowledge a flush, title change or reservation.
  const unsupported = () => { throw Error('Expected a Rust schedule delivery handle'); };
  ctx.provide('agents', { get: () => undefined, withoutInitiator: job => callerPreset.exit(job) });
  ctx.provide('sessions', { flush: unsupported });
  ctx.provide('sessionController', { create: unsupported, resolveAgent: unsupported });
  ctx.provide('sessionTitle', { get: unsupported, rename: unsupported, config: { maxTitleBytes: 80 } });
  ctx.provide('agentPresets', {
    composedPreset: () => callerPreset.getStore(),
    resolve,
  });
  ctx.provide('sessionPersistence', {
    async stat(id, { signal } = {}) {
      const result = await request(id, { kind: 'target' });
      signal?.throwIfAborted();
      if (result === 'workspaceArchived') throw Error('自动化任务目标会话已归档');
      if (result?.scheduleTarget) return result.scheduleTarget;
      if (result?.scheduleTarget === null || result === 'workspaceNotFound') return undefined;
      throw Error('读取自动化任务目标失败');
    },
  });
  ctx.effect(() => mountSchedule(ctx, request, signal, moduleUrl('dsh-session-persistence')), 'Rust schedule delivery');
  ctx.on('schedule/changed', () => {
    if (!signal.aborted) void call('changed', null).catch(() => {});
  });
}

async function scheduleRequest(owner, args, signal) {
  const dispatch = owner.dispatch ??= createMcpDispatch(owner.ctx, undefined, {
    registry: currentDesktop ? moduleUrl('dsh-tools') : undefined,
    scope: moduleUrl('dsh-scope'), pipeline: moduleUrl('dsh-tools/pipeline'), unscoped: true,
  });
  switch (args.operation) {
    case 'panel':
      return callRemote(owner, { service: 'schedule', method: args.method, params: [args.input, signal] });
    case 'active': return (await owner.ctx.schedule.catalog()).some(task => task.status === 'active' || task.executionActive === true);
    case 'tasks': return { ok: true, value: await owner.ctx.schedule.catalog() };
    case 'view': return { ok: true, value: await owner.ctx.schedule.view({ id: args.id }) };
    case 'delete': return { ok: true, value: await owner.ctx.schedule.edit({ id: args.id, action: 'delete' }) };
    case 'schedule-archive-activity':
    case 'schedule-archive-stop': return dispatch(args, signal);
    case 'catalog':
    case 'execute':
      if (!args.includeSchedule) break;
      const preset = args.preset;
      const binding = owner.roster.bindings.find(row => row.id === 'tool-schedule');
      if (!owner.ids.includes(binding?.id) || !binding.members.includes(preset)) break;
      return callerPreset.run(preset, () => dispatch({ ...args, onlySchedule: true }, signal));
  }
  throw Error('Invalid schedule request');
}
