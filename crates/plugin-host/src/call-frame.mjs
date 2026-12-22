// A call frame has only the handles passed by Core and effects owned by
// this invocation. It has no package resolver, application or service graph.
// Use the release's own schema, tracing, events and effect implementations.

let nextFrame = 0;
function callFrame(inputs = new Map(), events = Object.create(null), invocation) {
  const outputs = new Map();
  const lookup = key => outputs.get(key) ?? inputs.get(key);
  function frame(parent, plugin, config, entry) {
    const trace = value => abi.getTraceable(ctx, value);
    const api = {
      get: name => trace(lookup(name)),
      provide(name, value, check) {
        if (lookup(name)) throw Error('Service already registered: ' + name);
        if (check && !check.call(value)) throw Error('Unavailable service: ' + name);
        return fiber.effect(() => {
          outputs.set(name, value);
          return () => { outputs.delete(name); };
        });
      },
      extend: abi.Context.prototype.extend,
      effect: (...args) => fiber.effect(...args),
      inject: (inject, apply) => api.plugin({ inject, apply }),
      plugin(child, options = {}) {
        fiber.assertActive();
        return frame(ctx, child, options);
      },
      [abi.symbols.isolate]: Object.create(null),
      [abi.symbols.intercept]: Object.create(null),
    };
    if (invocation) Object.defineProperty(api, 'invocation', { get: invocation });
    const ctx = new Proxy(api, {
      get(target, key, receiver) {
        return Reflect.has(target, key) ? Reflect.get(target, key, receiver) : typeof key === 'string' ? receiver.get(key) : undefined;
      },
    });
    // The release uses root identity for per-scope caches. It never points
    // at another lease or at a registry.
    api.root = parent?.root ?? ctx;
    if (abi.symbols.root) api[abi.symbols.root] = api.root;
    const inject = abi.Inject.resolve(plugin?.inject);
    const fiber = api.fiber = new abi.Fiber(ctx, config, inject, null, abi.buildOuterStack());
    fiber.uid = ++nextFrame;
    fiber.entry = entry && { options: entry };
    api.reflect = { provide: api.provide, props: Object.create(null),
      bind: fn => new Proxy(fn, { apply: (target, self, args) => Reflect.apply(target, trace(self), args.map(trace)) }) };
    api.logger = new abi.LoggerService(ctx);
    // Internal lifecycle hooks stay local. Only plugin events cross frames.
    const bus = api.events = new abi.EventsService(ctx);
    const hooks = key => typeof key === 'string' && key.startsWith('internal/');
    bus._hooks = new Proxy(bus._hooks, {
      get: (local, key) => (hooks(key) ? local : events)[key],
      set(local, key, value) { (hooks(key) ? local : events)[key] = value; return true; },
    });
    for (const key of ['on','once','emit','parallel','serial','bail','waterfall']) {
      if (bus[key]) api[key] = bus[key].bind(bus);
    }
    // 0.3 binds OAuth via middleware. Only the granted account plugin may
    // bind this event, and only to its temporary, exact loopback endpoint.
    if (entry?.callback && inputs.has('webServer')) {
      const on = api.on;
      api.on = (event, handler, ...args) => event !== 'webserver/request'
        ? on(event, handler, ...args)
        : api.effect(() => inputs.get('webServer').register({
            kind: 'exact', path: entry.callback.path,
            handler(req, res) {
              Promise.resolve().then(() => handler(req, res, async () => {
                res.writeHead(404, { 'cache-control': 'no-store' }).end();
              })).catch(() => res.destroy());
            },
          }));
    }
    let cleanup;
    const disposeFrame = () => cleanup ??= Promise.resolve().then(async () => {
      // Cordis 4.1.0 exposes unloading (5) while child disposers run.
      // Hooks use the parent's state to decide whether to restore effects.
      fiber.uid = null;
      fiber.state = 5;
      let failure;
      try { api.emit('internal/plugin', fiber); } catch (error) { failure = error; }
      for (const dispose of fiber._disposables.clear()) {
        try { await dispose(); } catch (error) { failure ??= error; }
      }
      fiber.state = 4;
      if (failure) throw failure;
    });
    // Calling dispose early must also remove this handle from its parent's
    // effect list. Long-lived plugins can open many short-lived children.
    fiber.dispose = parent ? parent.effect(() => disposeFrame) : disposeFrame;
    const start = async () => {
      if (!plugin || fiber.uid === null || Object.keys(inject).some(key => lookup(key) === undefined)) return;
      const callback = typeof plugin === 'function' ? plugin : plugin.apply;
      if (typeof callback !== 'function') {
        throw Error('Missing Cordis plugin entry: ' + (plugin.name ?? Object.keys(plugin).join(', ')));
      }
      const validated = abi.resolveConfig(plugin, config);
      await fiber.effect(() => {
        if (!abi.isConstructor(callback)) return callback(ctx, validated);
        const instance = new callback(ctx, validated);
        for (const hook of instance[abi.symbols.initHooks] ?? []) hook();
        return instance[abi.Service.init]?.();
      });
    };
    const ready = Promise.resolve().then(start);
    // Fire-and-forget nested injections report their error on the local
    // logger. Awaiting the same handle still propagates the original error.
    ready.catch(error => api.logger.error(error));
    fiber.await = () => ready.then(() => fiber);
    const handle = Object.create(fiber);
    handle.then = (ok, fail) => fiber.await().then(ok, fail);
    return handle;
  }
  const owner = frame();
  return { ctx: owner.ctx, outputs, dispose: owner.dispose,
    run: (plugin, entry) => frame(owner.ctx, plugin, structuredClone(entry.config), entry) };
}
