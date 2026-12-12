import { readFileSync } from 'node:fs';
import { AsyncLocalStorage } from 'node:async_hooks';
import { mountSchedule } from '../../plugin-host/src/desktop-delivery.mjs';

// Entry point for the independent upstream comparison only.
import { mountMcp } from './mcp.mjs';
import { mountDelegation } from './comparison-catalog.mjs';
import { apply as mountBridge } from './permissions.mjs';
export { inject } from './permissions.mjs';

export function apply(ctx, config) {
  if (config.subagentCatalogsPath && config.sessionId) {
    config = { ...config, subagentCatalogs: JSON.parse(readFileSync(config.subagentCatalogsPath, 'utf8')) };
  }
  return mountBridge(ctx, config, undefined, (mutate, signal) => {
    ctx.inject(['tools', 'sessions'], scope => {
      scope.effect(() => mountMcp(scope, signal, config.sessionId || undefined), 'DSHR comparison MCP dispatch');
    });
    if (config.delegationPath) {
      ctx.inject(['tools', 'profileContext'], scope => mountDelegation(scope, config.delegationPath));
    }
    const scheduleRequest = (targetSessionId, request) => mutate('dshr:turn', {
      operation: 'schedule', targetSessionId, request,
    }, signal, null);
    ctx.inject(['sessions', 'sessionController'], scope => {
      scope.effect(() => mountSchedule(scope, scheduleRequest, signal), 'DSHR scheduled reminder delivery');
    });
    if (config.page === 'schedules') {
      ctx.inject(['remoteAccess', 'workspaceController'], scope => {
        scope.effect(() => mountScheduleCatalog(scope, scheduleRequest), 'DSHR Schedule target catalog');
      });
    }
    ctx.inject(['schedule', 'sessionPersistence', 'remoteAccess'], scope => {
      scope.effect(() => mountScheduleValidation(scope, scheduleRequest), 'DSHR Schedule target validation');
    });
    ctx.inject(['schedule'], scope => {
      scope.effect(() => observeScheduledWork(scope, signal), 'DSHR active scheduled work');
    });
  });
}

export function mountScheduleCatalog(ctx, request) {
  const { sessionController, workspaceController, remoteAccess } = ctx;
  const { list } = sessionController;
  const { follow } = workspaceController;
  const allowed = id => remoteAccess.allows({ kind: 'session', id });
  let archived = [];
  let inflight;

  function catalog() {
    inflight ??= request('', { kind: 'catalog' }).then(result => {
      const native = result?.scheduleCatalog;
      if (native && archiveChanged(native.archivedSessionIds)) {
        archived = native.archivedSessionIds;
        workspaceController.feed.publish({ type: 'archived', archivedSessionIds: archived });
      }
      return native?.items ?? [];
    }).finally(() => { inflight = undefined; });
    return inflight;
  }

  function archiveChanged(next) {
    return next.length !== archived.length || next.some((id, index) => id !== archived[index]);
  }

  sessionController.list = async function (input, signal) {
    const [original, native] = await Promise.all([list.call(this, input, signal), catalog()]);
    signal?.throwIfAborted();
    const items = new Map(original.items.map(item => [item.sessionId, item]));
    for (const item of native) {
      if (allowed(item.sessionId) && !items.has(item.sessionId)) items.set(item.sessionId, item);
    }
    return { ...original, items: [...items.values()].sort((left, right) => right.updatedAt - left.updatedAt) };
  };

  workspaceController.follow = async function* (signal) {
    await catalog();
    const mergeArchived = ids => [...new Set([...ids, ...archived.filter(allowed)])];
    for await (const frame of follow.call(this, signal)) {
      if (frame.type === 'baseline' || frame.type === 'replace') {
        yield { ...frame, value: { ...frame.value, archivedSessionIds: mergeArchived(frame.value.archivedSessionIds) } };
      } else if (frame.type === 'archived') {
        yield { ...frame, archivedSessionIds: mergeArchived(frame.archivedSessionIds) };
      } else {
        yield frame;
      }
    }
  };

  return () => {
    sessionController.list = list;
    workspaceController.follow = follow;
  };
}

export function mountScheduleValidation(ctx, request) {
  const { sessionPersistence, schedule } = ctx;
  const { stat } = sessionPersistence;
  const { create, edit } = schedule;
  const validation = new AsyncLocalStorage();
  // Native metadata is available during original Schedule validation, including
  // model tool calls. The other persistence consumers still use their own store.
  schedule.create = function (...args) { return validation.run(true, () => create.apply(this, args)); };
  schedule.edit = function (...args) { return validation.run(true, () => edit.apply(this, args)); };
  sessionPersistence.stat = async function (id, options) {
    if (validation.getStore() && ctx.remoteAccess.allows({ kind: 'session', id })) {
      const result = await request(id, { kind: 'target' });
      options?.signal?.throwIfAborted();
      if (result === 'workspaceArchived') throw new Error('自动化任务目标会话已归档');
      if (result?.scheduleTarget) return result.scheduleTarget;
    }
    return stat.call(this, id, options);
  };
  return () => {
    sessionPersistence.stat = stat;
    schedule.create = create;
    schedule.edit = edit;
    validation.disable();
  };
}

export function observeScheduledWork(ctx, signal) {
  let revision = 0;
  let previous = false;
  const refresh = () => {
    const stamp = ++revision;
    void ctx.schedule.catalog().then(tasks => {
      if (signal.aborted || stamp !== revision || !process.connected) return;
      const active = tasks.some(task => task.status === 'active' || task.executionActive === true);
      if (active === previous) return;
      previous = active;
      process.send({ type: 'dshr:schedule-active', active }, () => {});
    }).catch(() => {});
  };
  const dispose = ctx.on('schedule/changed', () => {
    if (!signal.aborted && process.connected) process.send({ type: 'dshr:schedule-changed' }, () => {});
    refresh();
  });
  refresh();
  return () => {
    revision++;
    dispose();
  };
}
