import { projectedSessions } from './session-export.mjs';

export async function apply(ctx, config) {
  const projection = projectedSessions();
  ctx.provide('sessionPersistence', projection.service);
  const compatibility = await import('./permissions.mjs');
  ctx.on('webserver/index-inject', table => {
    table.push({ kind: 'global', name: '__DSHR_SHARED_DESKTOP__', value: true });
  });
  await ctx.plugin(compatibility, {
    selectedWindow: true, shared: true, delegationPath: config.delegationPath,
  });
  ctx.on('agent/pre-step', async () => ({ kind: 'reject' }));
  let query;
  ctx.inject(['sessionQuery'], scope => scope.effect(() => {
    query = scope.sessionQuery;
    return () => { query = undefined; };
  }, 'DSHR binds the selected Core session'));
  ctx.effect(() => {
    let alive = true;
    let admission = Promise.resolve();
    let attached, pending;
    async function verifySelection(sessionId, workspace) {
      if (!query || attached?.sessionId !== sessionId || attached.workspace !== workspace) {
        throw new Error('侧栏会话与当前工作区不匹配。');
      }
      using view = await query.observeSession(sessionId);
      if (view.header.id !== sessionId || view.header.cwd !== workspace) {
        throw new Error('侧栏会话与当前工作区不匹配。');
      }
    }
    const activate = message => {
      if (['dshr:compat-attach', 'dshr:compat-detach'].includes(message?.type)) {
        const { type, id, config } = message;
        if (type === 'dshr:compat-attach' && message.seed) {
          if (pending?.id !== id) pending = { id, batch: new compatibility.HistoryBatch() };
          pending.batch.push(message);
          return;
        }
        const batch = pending?.id === id ? pending.batch : undefined;
        if (batch) pending = undefined;
        admission = admission.then(async () => {
          if (!alive) return;
          if (attached && (type === 'dshr:compat-attach' || id === attached.id)) {
            const previous = attached;
            attached = undefined;
            await previous.fiber.dispose();
          }
          if (type === 'dshr:compat-detach') return;
          if (!batch) throw new Error('缺少当前会话历史。');
          const history = batch.finish(config.sessionId, config.workspace, config.subagentCatalogs);
          const fiber = ctx.plugin({
            name: 'dshr-shared-session', inject: compatibility.inject,
            apply: (scope, options) => compatibility.apply(scope, options, history, undefined, projection),
          }, {
            ...config, selectedWindow: true, sessionOnly: true, page: 'session', sharedScope: id,
          });
          attached = { id, fiber, sessionId: config.sessionId, workspace: config.workspace };
          await fiber;
          if (alive && process.connected) process.send({ type: 'dshr:compat-attached', id }, () => {});
        }).catch(error => {
          if (alive && process.connected) process.send({ type: 'dshr:compat-attached', id,
            error: String(error.message ?? error) }, () => {});
        });
        return;
      }
      if (message?.type !== 'dshr:sidebar-activate' || typeof message.id !== 'string'
        || typeof message.sessionId !== 'string') return;
      const { id, sessionId, workspace, attachBlankWorkspace } = message;
      const reply = error => {
        if (alive && process.connected) {
          process.send({ type: 'dshr:sidebar-activated', id, sessionId, error }, () => {});
        }
      };
      admission = admission.then(async () => {
        if (!alive) return;
        await verifySelection(sessionId, workspace);
        if (attachBlankWorkspace === true) {
          // The workspace picker otherwise creates a different draft for the original mode selector.
          const registry = ctx.get('workspaceRegistry');
          if (!registry) throw new Error('请在插件管理中启用工作区服务。');
          const owner = await registry.resolveByPath(workspace) ?? await registry.create(workspace);
          await owner.attachSession(sessionId);
        }
        reply();
      }).catch(error => reply(String(error.message ?? error)));
    };
    process.on('message', activate);
    if (process.connected) process.send({ type: 'dshr:sidebar-online' }, () => {});
    return () => {
      alive = false;
      process.off('message', activate);
    };
  }, 'DSHR activates the selected sidebar session');
}
