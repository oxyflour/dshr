import { injectServices } from './react-services.mjs';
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
    if (name.startsWith('remote.')) {
      const key = name.slice(7);
      if (ctx.remote && Object.hasOwn(ctx.remote, key)) return ctx.remote[key];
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
  };
  if (services.slots?.scope) ctx.slots = services.slots.scope(effect);
  view?.disposers.push(dispose);
  return ctx;
}

export function createClientInstaller(ctx, clients, enabled) {
  const installed = new Set();
  return (key, selected = true) => {
    if (!selected || !enabled.has('@deepseek-ai/dsh-client-ui-' + key)) return false;
    if (!installed.has(key)) {
      const client = clients.get(key);
      if (!client) throw new Error('Missing verified Desktop Client ' + key);
      ctx.plugin(client);
      installed.add(key);
    }
    return true;
  };
}
