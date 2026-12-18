export const runnerPath = 'dsh/node_modules/@deepseek-ai/dsh-cordis-client-runner/lib/client.js';
export const runnerDigest = '45481c2cdab7428e3474d308f4b092ba0a41da32afd817a9f984fc96a3443f91';
export const themePath = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/lib/client.js';
export const themeDigest = 'af8d2242a50b78f50a02e6b2601b178c40e85e8ca2f65ae6e1b7f6bc18042617';
export const preludeSource = `{
  const noop = () => {};
  globalThis.console = { error: noop, warn: noop, info: noop, log: noop, debug: noop };
  globalThis.queueMicrotask = fn => { Promise.resolve().then(fn); };
  const timers = new Map();
  let nextId = 0;
  const schedule = (fn, delay, repeat, args) => {
    const id = ++nextId;
    const period = Math.max(repeat ? 1 : 0, Number(delay) || 0);
    timers.set(id, { fn, due: Date.now() + period, period, repeat, args });
    return id;
  };
  globalThis.setTimeout = (fn, delay, ...args) => schedule(fn, delay, false, args);
  globalThis.setInterval = (fn, delay, ...args) => schedule(fn, delay, true, args);
  globalThis.clearTimeout = globalThis.clearInterval = id => { timers.delete(id); };
  globalThis.dshrCordisTick = () => {
    const now = Date.now();
    for (const [id, timer] of [...timers]) {
      if (timer.due > now || !timers.has(id)) continue;
      if (timer.repeat) timer.due = now + timer.period;
      else timers.delete(id);
      timer.fn(...timer.args);
    }
  };
}`;
