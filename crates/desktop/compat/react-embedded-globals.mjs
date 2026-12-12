// Minimal APIs used by the locked embedded Clients. Timers run
// on the owning JS thread. An idle runtime does not poll.
const timers = new Map();
let nextTimer = 0;
function schedule(callback, ms, repeat, args) {
  const delay = Math.max(repeat ? 1 : 0, Number(ms) || 0);
  timers.set(++nextTimer, { callback, args, due: Date.now() + delay, period: repeat ? delay : 0 });
  return { id: nextTimer, unref() { return this; } };
}
function tick() {
  const now = Date.now();
  for (const [id, timer] of [...timers]) {
    if (timer.due > now || !timers.has(id)) continue;
    if (timer.period) timer.due = now + timer.period;
    else timers.delete(id);
    timer.callback(...timer.args);
  }
}
function wait() {
  if (!timers.size) return -1;
  let due = Infinity;
  for (const timer of timers.values()) due = Math.min(due, timer.due);
  return Math.max(0, Math.min(2147483647, due - Date.now()));
}
class EventTarget {
  listeners = new Map();
  addEventListener(name, callback, options) {
    if (!this.listeners.has(name)) this.listeners.set(name, new Map());
    this.listeners.get(name).set(callback, options?.once);
  }
  removeEventListener(name, callback) { this.listeners.get(name)?.delete(callback); }
  dispatchEvent(event) {
    for (const [callback, once] of [...(this.listeners.get(event.type) ?? [])]) {
      if (once) this.removeEventListener(event.type, callback);
      callback.call(this, event);
    }
  }
}
class AbortSignal extends EventTarget {
  aborted = false;
  throwIfAborted() { if (this.aborted) throw this.reason; }
  static abort(reason) { const c = new AbortController(); c.abort(reason); return c.signal; }
  static any(signals) {
    const c = new AbortController();
    const removals = [];
    for (const signal of signals) {
      const abort = () => {
        for (const remove of removals) remove();
        c.abort(signal.reason);
      };
      if (signal.aborted) { abort(); break; }
      signal.addEventListener('abort', abort);
      removals.push(() => signal.removeEventListener('abort', abort));
    }
    return c.signal;
  }
}
class AbortController {
  signal = new AbortSignal();
  abort(reason = new Error('Aborted')) {
    if (this.signal.aborted) return;
    this.signal.aborted = true;
    this.signal.reason = reason;
    this.signal.dispatchEvent({ type: 'abort', target: this.signal });
  }
}
const clear = id => timers.delete(id?.id ?? id);
Object.assign(globalThis, {
  EventTarget, AbortSignal, AbortController,
  Event: class { constructor(type, options) { this.type = type; Object.assign(this, options); } },
  performance: { now: () => dshrNow() },
  queueMicrotask: callback => Promise.resolve().then(callback),
  setTimeout: (fn, ms, ...args) => schedule(fn, ms, false, args),
  setInterval: (fn, ms, ...args) => schedule(fn, ms, true, args),
  setImmediate: (fn, ...args) => schedule(fn, 0, false, args),
  clearTimeout: clear, clearInterval: clear, clearImmediate: clear,
  structuredClone: value => value === undefined ? undefined : JSON.parse(JSON.stringify(value)),
  crypto: { randomUUID: () => dshrUUID(), getRandomValues(bytes) {
    if (!(bytes instanceof Uint8Array) || bytes.length > 65536) throw new Error('Invalid random buffer');
    bytes.set(JSON.parse(dshrRandom(bytes.length)));
    return bytes;
  } },
  console: { error: (...args) => dshrLog(args.join(' ')), warn: (...args) => dshrLog(args.join(' ')) },
  dshrTick: tick, dshrWait: wait,
});

function delay(ms, value, { signal } = {}) {
  return new Promise((resolve, reject) => {
    signal?.throwIfAborted();
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', abort);
      resolve(value);
    }, ms);
    function abort() { clearTimeout(timer); reject(signal.reason); }
    signal?.addEventListener('abort', abort, { once: true });
  });
}
export { delay as setTimeout };
