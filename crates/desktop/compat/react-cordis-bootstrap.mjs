export const runnerPath = 'dsh/node_modules/@deepseek-ai/dsh-cordis-client-runner/lib/client.js';
export const runnerDigest = '39f7aa6c8475a2a2eb266de38f464a6e134220e1330629f2b17132ea32727505';
export const themePath = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/lib/client.js';
export const themeDigest = 'b9cfc9104429db79a671dc1adbf0766a2c41771e022d1cd9626c339c182e83e2';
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
