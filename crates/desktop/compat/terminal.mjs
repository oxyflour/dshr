import { isAbsolute } from 'node:path';

const userTerminalMethods = new Set([
  'terminal/environment', 'terminal/shells', 'terminal/create',
  'terminal/attach', 'terminal/rename', 'terminal/close',
]);

export function mountTerminal(ctx, sessionId, directories) {
  const gateway = ctx.typertGateway;
  // The locked Gateway resolves Agent lookups after validating the owning resource and
  // the wire arguments. Only the original manual-terminal calls get a process owner.
  const resolve = gateway.resolveParameter;
  async function resolveTerminal(parameter, args, endpoint) {
    if (!userTerminalMethods.has(endpoint) || parameter.source !== 'lookup'
      || parameter.lookup !== 'agent' || parameter.wire !== 'agentId') {
      return resolve.call(this, parameter, args, endpoint);
    }
    if (args.agentId !== sessionId) {
      throw Object.assign(new Error('当前窗口的会话已更改。'), {
        isDSHRemoteError: true, code: 'gateway/lookup-not-found', details: { endpoint, field: 'agentId' },
      });
    }
    const { workspace, current } = await directories();
    if (!isAbsolute(workspace) || !isAbsolute(current)) throw new Error('当前会话没有可用的工作目录。');
    const workingDirectory = {
      get: () => current,
      async ensure(_owner, signal) {
        for (const path of new Set([current, workspace])) {
          signal.throwIfAborted();
          const target = await ctx.fs.resolve(path, { signal });
          if ((await ctx.fs.stat(target, signal))?.type === 'directory') return path;
        }
        throw new Error('当前会话的工作目录已不存在。');
      },
    };
    return {
      id: sessionId,
      ctx: {
        effect: ctx.effect.bind(ctx),
        get(name) {
          if (name === 'workingDirectory') return workingDirectory;
          if (name === 'subprocess' || name === 'sandboxPolicy') return ctx.get(name);
          return undefined;
        },
      },
    };
  }
  gateway.resolveParameter = resolveTerminal;
  return () => {
    if (gateway.resolveParameter === resolveTerminal) gateway.resolveParameter = resolve;
  };
}
