import { injectServices } from './react-services.mjs';
// The original Client guard and TimerService share this in-realm context.
// Services and effects belong to a single mounted fiber.
export class Context {
  #active = true;
  #cleanups = [];
  #services;
  #events;

  constructor(services, inject, events) {
    this.fiber = { inject };
    this.#services = new Map(services);
    this.#events = events;
  }

  get(name) {
    if (this.#services.has(name)) return this.#services.get(name);
    if (name === 'timer') return this.#services.get('std:timer');
    if (name === 'std:timer') return this.#services.get('timer');
  }

  inject(names, ready) {
    return injectServices(this, names, ready);
  }

  effect(start) {
    if (!this.#active) throw new Error('Cordis Client was unloaded');
    const detach = start();
    if (typeof detach !== 'function') return () => {};
    let attached = true;
    const cleanup = () => {
      if (!attached) return;
      attached = false;
      const index = this.#cleanups.indexOf(cleanup);
      if (index >= 0) this.#cleanups.splice(index, 1);
      return detach();
    };
    this.#cleanups.push(cleanup);
    return cleanup;
  }

  provide(name, service) {
    if (this.#services.has(name)) throw new Error(`Cordis service ${name} already exists`);
    const isStdTimer = name === 'std:timer';
    if (isStdTimer) this.std = { ...(this.std ?? {}), timer: service };
    return this.effect(() => {
      this.#services.set(name, service);
      return () => {
        this.#services.delete(name);
        if (isStdTimer && this.std?.timer === service) {
          const { timer: _removed, ...rest } = this.std;
          this.std = rest;
        }
      };
    });
  }

  mixin(serviceName, methods) {
    for (const method of methods) this[method] = (...args) => {
      const service = this.get(serviceName);
      return service[method](...args);
    };
  }

  on(name, listener) {
    return this.effect(() => {
      const subscribers = this.#events.get(name) ?? new Set();
      const forward = (...args) => listener(...args);
      if (typeof listener !== 'function') throw new TypeError('Cordis event listener must be a function');
      subscribers.add(forward);
      this.#events.set(name, subscribers);
      return () => {
        subscribers.delete(forward);
        if (!subscribers.size) this.#events.delete(name);
      };
    });
  }

  once(name, listener) {
    const detach = this.on(name, (...args) => {
      detach();
      return listener(...args);
    });
    return detach;
  }

  emit(name, ...args) {
    for (const listener of [...(this.#events.get(name) ?? [])]) listener(...args);
  }

  async dispose() {
    this.#active = false;
    let failure;
    for (const cleanup of this.#cleanups.splice(0).reverse()) {
      try { await cleanup(); }
      catch (error) { failure ??= error; }
    }
    if (failure) throw failure;
  }
}

export class Service {
  constructor(ctx, name) {
    this.ctx = ctx;
    ctx.provide(name, this);
  }
}
