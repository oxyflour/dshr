import { copyFile, mkdir, readdir } from 'node:fs/promises';
import { constants } from 'node:fs';
import { join } from 'node:path';

async function seedSessions(snapshotRoot) {
  for (const workspace of await readdir(snapshotRoot, { withFileTypes: true })) {
    if (!workspace.isDirectory()) continue;
    const source = join(snapshotRoot, workspace.name);
    for (const item of await readdir(source, { withFileTypes: true })) {
      if (!item.isDirectory()) continue;
      const destination = join(process.env.DSH_HOME, 'sessions', workspace.name, item.name);
      await mkdir(destination, { recursive: true });
      const filename = 'session.v4.jsonl.zstd';
      await copyFile(join(source, item.name, filename), join(destination, filename), constants.COPYFILE_EXCL)
        .catch(error => { if (error.code !== 'EEXIST') throw error; });
    }
  }
}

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
  ctx.inject(['sessionController', 'workingDirectory'], scope => scope.effect(() => {
    sessions = { controller: scope.sessionController, directory: scope.workingDirectory };
    return () => { sessions = undefined; };
  }, 'DSHR binds the original sidebar Session services'));
  ctx.effect(() => {
    let alive = true;
    let admission = Promise.resolve();
    let attached;
    const workspaces = new Map();
    async function bindSession(sessionId, workspace) {
      if (!sessions) throw new Error('请在插件管理中启用侧栏所需的会话和工作目录服务。');
      if (workspace !== undefined) {
        const known = workspaces.get(sessionId);
        if (known !== undefined && known !== workspace) throw new Error('侧栏会话已归属于另一个工作区。');
        if (known === undefined) {
          let result = compatibility && await sessions.controller.resolveAgent(sessionId);
          if (!result || result.error) {
            const created = await sessions.controller.create({ sessionId, cwd: workspace });
            if (created.sessionId !== sessionId) throw new Error('官方侧栏无法保留所选会话的身份。');
          }
          workspaces.set(sessionId, workspace);
        }
      }
      const result = await sessions.controller.resolveAgent(sessionId);
      if (result.error) throw result.error;
      return result.agent;
    }
    const activate = message => {
      if (compatibility && ['dshr:compat-attach', 'dshr:compat-detach'].includes(message?.type)) {
        const { type, id, config } = message;
        admission = admission.then(async () => {
          if (!alive) return;
          if (attached && (type === 'dshr:compat-attach' || id === attached.id)) {
            const previous = attached;
            attached = undefined;
            await previous.fiber.dispose();
          }
          if (type === 'dshr:compat-detach') return;
          await seedSessions(config.snapshotRoot);
          await bindSession(config.sessionId, config.workspace);
          const fiber = ctx.plugin(sessionBridge, {
            ...config, selectedWindow: true, sessionOnly: true, page: 'session', sharedScope: id,
          });
          attached = { id, fiber };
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
        const agent = await bindSession(sessionId, workspace);
        if (attachBlankWorkspace === true) {
          // The workspace picker otherwise creates a different draft for the original mode selector.
          const registry = ctx.get('workspaceRegistry');
          if (!registry) throw new Error('请在插件管理中启用工作区服务。');
          const owner = await registry.resolveByPath(workspace) ?? await registry.create(workspace);
          await owner.attachSession(sessionId);
        }
        const { directory } = sessions;
        if (workingDirectory !== undefined && workingDirectory !== directory.get(agent.session)) {
          await directory.set(agent, workingDirectory);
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
