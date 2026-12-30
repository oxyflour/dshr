import { injectServices } from './react-services.mjs';
import { createSnapshotStore } from './react-snapshot.mjs';
// One registration scope per mounted desktop Client group. Package loading
// and digest checks remain in host.load, before any Client gets services.
export class Service {
  static tracker = Symbol('tracked context');
  constructor(ctx, name) {
    this.ctx = ctx;
    ctx.provide(name, this);
  }
}

export function createClientContext(services, view) {
  const cleanups = new Set();
  const listeners = new Map();
  const requests = new Map();
  let closed = false;

  function assertOpen() {
    if (closed) throw new Error('Desktop Client scope is closed');
  }

  function effect(start) {
    assertOpen();
    const stop = start();
    if (typeof stop !== 'function') return () => {};
    const detach = () => {
      if (cleanups.delete(detach)) return stop();
    };
    cleanups.add(detach);
    if (closed) detach();
    return detach;
  }

  function dispose() {
    if (closed) return;
    closed = true;
    const errors = [];
    for (const detach of [...cleanups].reverse()) {
      try { detach(); } catch (error) { errors.push(error); }
    }
    if (errors.length) throw new AggregateError(errors, 'Desktop Client cleanup failed');
  }

  function get(name) {
    if (closed || typeof name !== 'string') return;
    if (name.startsWith('remote.') || name.startsWith('remote:')) {
      const key = name.slice(7);
      if (ctx.remote && Object.hasOwn(ctx.remote, key)) return ctx.remote[key];
    } else if (name.startsWith('connection.') || name.startsWith('connection:')) {
      const key = name.slice(11);
      if (ctx.connection && Object.hasOwn(ctx.connection, key)) return ctx.connection[key];
    } else if (name.startsWith('uiSession.') || name.startsWith('uiSession:')) {
      const key = name.slice(10);
      if (ctx.uiSession && Object.hasOwn(ctx.uiSession, key)) return ctx.uiSession[key];
    } else if (name === 'std:timer') {
      return ctx.std?.timer ?? ctx.timer;
    } else if (Object.hasOwn(ctx, name)) return ctx[name];
  }

  function on(name, listener) {
    return effect(() => {
      const group = listeners.get(name) ?? new Set();
      const forward = (...args) => listener(...args);
      group.add(forward);
      listeners.set(name, group);
      return () => {
        group.delete(forward);
        if (!group.size) listeners.delete(name);
      };
    });
  }

  function plugin(client, config) {
    assertOpen();
    try {
      if (typeof client === 'function') return new client(ctx, config);
      return effect(() => client.apply(ctx, config));
    } catch (error) {
      try { dispose(); } catch (failure) { throw new AggregateError([error, failure]); }
      throw error;
    }
  }

  const ctx = {
    ...services, get, effect, on, dispose, plugin,
    handle(name, handler) {
      if (requests.has(name)) throw new Error('Duplicate Desktop Client handler ' + name);
      return effect(() => {
        requests.set(name, handler);
        return () => requests.delete(name);
      });
    },
    request(name, owner, ...args) {
      assertOpen();
      const handler = requests.get(name);
      if (!handler) throw new Error('Missing Desktop Client handler ' + name);
      return handler.call(owner, ...args);
    },
    provide(name, value) {
      if (name in ctx) throw new Error('Duplicate Desktop Client service ' + name);
      return effect(() => {
        ctx[name] = value;
        return () => { delete ctx[name]; };
      });
    },
    inject(names, ready) {
      assertOpen();
      return injectServices(ctx, names, active => effect(() => ready(active)));
    },
    emit(name, ...args) {
      for (const listener of [...(listeners.get(name) ?? [])]) {
        if (listeners.get(name)?.has(listener)) listener(...args);
      }
    },
    async parallel(name, ...args) {
      assertOpen();
      await Promise.all([...(listeners.get(name) ?? [])].map(listener => listener(...args)));
    },
  };
  ctx.reflect = { provide: ctx.provide };
  if (services.access) ctx.remoteAccess = {
    whenAccess(action, run) {
      if (!services.access.includes(action)) return () => {};
      return effect(() => {
        const result = run();
        if (typeof result?.next !== 'function') return result;
        const disposers = Array.from(result).filter(value => typeof value === 'function').reverse();
        return () => { for (const dispose of disposers) dispose(); };
      });
    },
  };
  if (services.slots?.scope) ctx.slots = services.slots.scope(effect);
  view?.disposers.push(dispose);
  return ctx;
}

export function createClientInstaller(ctx, clients, enabled) {
  const installed = new Set();
  return (key, selected = true) => {
    const id = key.startsWith('@') ? key : '@deepseek-ai/dsh-client-ui-' + key;
    if (!selected || !enabled.has(id)) return false;
    if (!installed.has(key)) {
      const client = clients.get(key);
      if (!client) throw new Error('Missing verified Desktop Client ' + key);
      ctx.plugin(client);
      installed.add(key);
    }
    return true;
  };
}

// Each optional Client owns its registrations. A failed module must not
// dispose the shell, or another Client's slots, when rolling back its effects.
export function createClientGroup(owner, pins, load) {
  const state = createSnapshotStore({ syncing: false, failures: [] });
  const mounted = new Map();
  let selection, closed = false;
  const retry = async () => {
    if (closed || !selection) return;
    const { enabled, services } = selection;
    const failures = [];
    state.set({ syncing: true, failures: [] });
    for (const [key, digest] of Object.entries(pins)) {
      const id = digest.name ?? '@deepseek-ai/dsh-client-ui-' + key;
      if (mounted.has(id) || !enabled.has(id)) continue;
      const ctx = createClientContext({ ...services, modules: { entries }, logger: console });
      try {
        const client = load({ [key]: digest }, ctx).get(key);
        const installed = injectServices(ctx, client.inject, () => {
          ctx.plugin(client);
          return true;
        });
        if (installed) mounted.set(id, ctx);
        else ctx.dispose();
      } catch (error) {
        ctx.dispose();
        failures.push({ id, message: String(error.message ?? error) });
      }
    }
    state.set({ syncing: false, failures });
  };
  const entries = { state, retry };
  function clear() {
    const previous = [...mounted.values()].reverse();
    mounted.clear();
    const failures = [];
    for (const scope of previous) {
      try { scope.dispose(); } catch (error) { failures.push(error); }
    }
    if (failures.length) throw new AggregateError(failures, 'Desktop Client group cleanup failed');
  }
  owner.effect(() => () => { closed = true; selection = undefined; clear(); });
  return async (enabled, services) => {
    if (closed) return;
    const next = new Set(enabled);
    // Revisit pending dependencies when the surface gains or loses a service.
    // Fresh RPC closures on each describe do not themselves invalidate stores.
    const available = Object.keys(services).filter(key => services[key] !== undefined)
      .concat(Object.keys(services.remote ?? {}).flatMap(key => ['remote.' + key, 'remote:' + key])).sort().join('\n');
    if (selection && selection.available === available && selection.services.slots === services.slots &&
        next.size === selection.enabled.size && [...next].every(id => selection.enabled.has(id))) return;
    clear();
    selection = { enabled: next, services, available };
    await retry();
  };
}
