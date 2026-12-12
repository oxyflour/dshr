export const runnerPath = 'dsh/node_modules/@deepseek-ai/dsh-cordis-client-runner/lib/client.js';
export const runnerDigest = 'cb8242bef68b6318e6a5534a760a396133638c802c753328981e87d108171b9d';
export const themePath = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/lib/client.js';
export const themeDigest = '6bf9c4c2c5b5e9bdd91dd0974c0a7e6d809945938626b4031cd29d28bff188df';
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
