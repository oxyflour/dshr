const actions = {
  archiveSession: ['archive', 'archivedSessionIds'],
  unarchiveSession: ['unarchive', 'archivedSessionIds'],
  pinSession: ['pin', 'pinnedSessionIds'],
  unpinSession: ['unpin', 'pinnedSessionIds'],
};

export function mountWorkspace(controller, sessionId, initialFlags, mutate, register, lifetime) {
  const { feed, commands } = controller;
  const baseline = feed.baseline;
  const follow = feed.follow;
  let flags = initialFlags ?? { revision: 0, archived: false, pinned: false };
  const scoped = () => ({
    archivedSessionIds: flags.archived ? [sessionId] : [],
    pinnedSessionIds: flags.pinned ? [sessionId] : [],
  });

  feed.baseline = function () { return { ...baseline.call(this), ...scoped() }; };
  feed.follow = async function* (signal) {
    for await (const frame of follow.call(this, signal)) {
      // The original registry still owns workspace ordering and its own domain.
      // Session pin and archive membership is supplied by the desktop.
      if (frame.type === 'archived') yield { type: 'archived', archivedSessionIds: scoped().archivedSessionIds };
      else if (frame.type === 'pinned') yield { type: 'pinned', pinnedSessionIds: scoped().pinnedSessionIds };
      else yield frame;
    }
  };

  function publish(next) {
    if (!Number.isSafeInteger(next?.revision) || next.revision <= flags.revision) return;
    const previous = flags;
    flags = next;
    if (flags.archived !== previous.archived) feed.publish({ type: 'archived', archivedSessionIds: scoped().archivedSessionIds });
    if (flags.pinned !== previous.pinned) feed.publish({ type: 'pinned', pinnedSessionIds: scoped().pinnedSessionIds });
  }
  const sync = (message) => {
    if (message?.type === 'dshr:workspace-flags' && message.sessionId === sessionId) publish(message.flags);
  };
  process.on('message', sync);

  const original = new Map();
  const disposers = [];
  for (const [method, [action, key]] of Object.entries(actions)) {
    async function run(request, signal, failure) {
      if (request?.sessionId !== sessionId) return failure('session/not-found', '当前窗口的会话已更改。', { sessionId: request?.sessionId });
      if (request.stopActivity !== undefined && (action !== 'archive' || typeof request.stopActivity !== 'boolean')) {
        return failure('gateway/arguments-invalid', '会话列表操作的参数无效。');
      }
      const result = await mutate(action, request.stopActivity === true, signal);
      if (result?.workspaceChanged) {
        publish(result.workspaceChanged);
        return { ok: true, value: { [key]: scoped()[key] } };
      }
      if (Array.isArray(result?.workspaceActive)) {
        return failure('workspace/session-active', '会话仍有正在进行的工作。', { sessionId, activity: result.workspaceActive });
      }
      if (result === 'workspaceArchived') return failure('gateway/bad-request', '请先取消归档。', {});
      if (result === 'workspaceNotFound') return failure('session/not-found', '找不到当前会话。', { sessionId });
      return failure('gateway/service-unavailable', '无法保存会话列表状态。');
    }
    original.set(method, commands[method]);
    commands[method] = (request) => run(request, lifetime, (code, message, details = {}) => {
      throw Object.assign(new Error(message), { isDSHRemoteError: true, code, details });
    }).then(({ value }) => value);
    disposers.push(register(`workspace/${method}`, ({ request }, signal, failure) => run(request, signal, failure)));
  }
  return () => {
    process.off('message', sync);
    feed.baseline = baseline;
    feed.follow = follow;
    for (const [method, handler] of original) commands[method] = handler;
    for (const dispose of disposers) if (typeof dispose === 'function') dispose();
  };
}
