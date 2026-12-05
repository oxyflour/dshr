// A DSHR composition plugin. The locked Session service registers its own
// agents and the locked terminal controller owns its own processes.
export function apply(ctx) {
  // The original Agents supply terminal and filesystem context. The sidebar
  // profile contains no DSHR turns and submits no model steps.
  ctx.on('agent/pre-step', async () => ({ kind: 'reject' }));
  const notifySettings = () => {
    if (process.connected) process.send({ type: 'dshr:ui-settings-changed' }, () => {});
  };
  ctx.on('plugin-manager/changed', notifySettings);
  ctx.on('settings/document-updated', (namespace) => {
    if (['ui-theme', 'permission', 'ui-conversation', 'ui-chat'].includes(namespace)) notifySettings();
  });
  let sessions;
  ctx.inject(['sessionController', 'workingDirectory'], scope => scope.effect(() => {
    sessions = { controller: scope.sessionController, directory: scope.workingDirectory };
    return () => { sessions = undefined; };
  }, 'DSHR binds the original sidebar Session services'));
  ctx.effect(() => {
    let alive = true;
    let admission = Promise.resolve();
    const workspaces = new Map();
    const activate = message => {
      if (message?.type !== 'dshr:sidebar-activate' || typeof message.id !== 'string'
        || typeof message.sessionId !== 'string') return;
      const { id, sessionId, workspace, workingDirectory } = message;
      const reply = error => {
        if (alive && process.connected) {
          process.send({ type: 'dshr:sidebar-activated', id, sessionId, error }, () => {});
        }
      };
      admission = admission.then(async () => {
        if (!alive) return;
        if (!sessions) throw new Error('请在插件管理中启用侧栏所需的会话和工作目录服务。');
        const { controller, directory } = sessions;
        if (workspace !== undefined) {
          const known = workspaces.get(sessionId);
          if (known !== undefined && known !== workspace) throw new Error('侧栏会话已归属于另一个工作区。');
          if (known === undefined) {
            const created = await controller.create({ sessionId, cwd: workspace });
            if (created.sessionId !== sessionId) throw new Error('官方侧栏无法保留所选会话的身份。');
            workspaces.set(sessionId, workspace);
          }
        }
        const result = await controller.resolveAgent(sessionId);
        if (result.error) throw result.error;
        if (workingDirectory !== undefined && workingDirectory !== directory.get(result.agent.session)) {
          await directory.set(result.agent, workingDirectory);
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
