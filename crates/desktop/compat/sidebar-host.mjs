// A DSHR composition plugin. The locked Session service registers its own
// agents and the locked terminal controller owns its own processes.
export async function apply(ctx, config) {
  const compatibility = config?.shared ? await import('./permissions.mjs') : undefined;
  const sessionBridge = compatibility && {
    name: 'dshr-shared-session', inject: compatibility.inject, apply: compatibility.apply,
  };
  if (compatibility) {
    ctx.on('webserver/index-inject', table => {
      table.push({ kind: 'global', name: '__DSHR_SHARED_DESKTOP__', value: true });
    });
    await ctx.plugin(compatibility, {
      selectedWindow: true, shared: true, page: 'schedules', delegationPath: config.delegationPath,
    });
  }
  // The original Agents supply terminal and filesystem context. The sidebar
  // profile contains no DSHR turns and submits no model steps.
  ctx.on('agent/pre-step', async () => ({ kind: 'reject' }));
  const notifySettings = () => {
    if (process.connected) process.send({ type: 'dshr:ui-settings-changed' }, () => {});
  };
  if (!compatibility) {
    ctx.on('plugin-manager/changed', notifySettings);
    ctx.on('settings/document-updated', (namespace) => {
      if (['ui-theme', 'permission', 'ui-conversation', 'ui-chat'].includes(namespace)) notifySettings();
    });
  }
  let sessions;
  ctx.inject(['sessionController', 'workingDirectory', 'sessionQuery', 'sessions'], scope => scope.effect(() => {
    sessions = { controller: scope.sessionController, directory: scope.workingDirectory,
      query: scope.sessionQuery, store: scope.sessions };
    return () => { sessions = undefined; };
  }, 'DSHR binds the original sidebar Session services'));
  ctx.effect(() => {
    let alive = true;
    let admission = Promise.resolve();
    let attached, pending;
    async function selectDirectory(sessionId, workspace, requested) {
      if (!sessions) throw new Error('请在插件管理中启用侧栏所需的会话和工作目录服务。');
      const { controller, directory, query, store } = sessions;
      if (compatibility) {
        if (attached?.sessionId !== sessionId || attached.workspace !== workspace) {
          throw new Error('侧栏会话与当前工作区不匹配。');
        }
        // Opening history does not need a live Agent. The terminal gateway
        // resolves its own owner if a terminal is actually requested.
        using view = await query.observeSession(sessionId);
        if (view.header.id !== sessionId || view.header.cwd !== workspace) {
          throw new Error('侧栏会话与当前工作区不匹配。');
        }
        const live = store.get(sessionId);
        const current = live ? directory.get(live) : view.projections?.values.workingDirectory;
        if (requested === undefined || requested === current) return;
      }
      const result = await controller.resolveAgent(sessionId);
      if (result.error) throw result.error;
      const { agent } = result;
      if (agent.id !== sessionId || (workspace !== undefined && agent.session.header.cwd !== workspace)) {
        throw new Error('侧栏会话与当前工作区不匹配。');
      }
      if (requested !== undefined && requested !== directory.get(agent.session)) {
        await directory.set(agent, requested);
      }
    }
    const activate = message => {
      if (compatibility && ['dshr:compat-attach', 'dshr:compat-detach'].includes(message?.type)) {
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
            ...sessionBridge, apply: (scope, options) => compatibility.apply(scope, options, history),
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
      const { id, sessionId, workspace, workingDirectory, attachBlankWorkspace } = message;
      const reply = error => {
        if (alive && process.connected) {
          process.send({ type: 'dshr:sidebar-activated', id, sessionId, error }, () => {});
        }
      };
      admission = admission.then(async () => {
        if (!alive) return;
        await selectDirectory(sessionId, workspace, workingDirectory);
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
