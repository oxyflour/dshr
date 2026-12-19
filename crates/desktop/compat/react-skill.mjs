export const skillClientDigest = '5ec857f0536e36c07ce16c212e0ce41ce3afce0a13f8ba113893d1681ebb1965';

const noop = () => {};
const unavailable = { ok: false, error: { code: 'gateway/service-unavailable', message: '无法读取当前会话的技能目录。' } };

export function registerTranscriptSkill(host, view, ctx, client) {
  const binding = { session: { getSnapshot: () => ({ openState: 'open' }) } };
  const active = id => host.current === view && id === view.session;
  client.apply({ ...ctx,
    inputTriggers: { registerSource: () => noop },
    sessions: { ...ctx.sessions,
      scope: id => active(id) ? ctx : undefined,
      binding: id => active(id) ? binding : undefined,
      subagentAddress: () => undefined,
      async using(id, { signal }, run) {
        if (!active(id)) throw new Error('Desktop session changed');
        signal.throwIfAborted();
        return run({ binding });
      },
    },
    remote: {
      skills: {
        async list({ sessionId }, signal) {
          if (!active(sessionId)) return unavailable;
          return await host.invokeRequest(view, 'tools', 'skillCatalogRequest', {}, { signal }) ?? unavailable;
        },
      },
      $on(name, callback) {
        if (name === 'plugin-manager/changed') view.skillCatalogChanged = callback;
        return noop;
      },
    },
    sidebarRight: { openResource(address) {
      if (host.current === view) host.invoke(view, 'tools', 'skillResource', { address });
    } },
    on: noop,
    effect(run) {
      const dispose = run();
      if (typeof dispose === 'function') view.disposers.push(dispose);
      return typeof dispose === 'function' ? dispose : noop;
    },
  });
}
