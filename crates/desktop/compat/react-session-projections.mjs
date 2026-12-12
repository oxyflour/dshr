import { setTimeout as delay } from 'node:timers/promises';

// Each reply is one committed cut for all requested keys, never a partial delta.
export function createSessionProjectionReader(sessionId, request) {
  const subscribers = new Map();
  let lifetime;
  async function read(signal) {
    let after = null;
    while (!signal.aborted) {
      const watches = [...subscribers];
      const result = await request(watches.map(([key]) => key), after, signal).catch(() => null);
      if (signal.aborted) return;
      if (result?.sessionId === sessionId && Number.isSafeInteger(result.asOfSeq)
        && (after === null || result.asOfSeq > after) && result.values) {
        after = result.asOfSeq;
        for (const [key, watch] of watches) {
          if (subscribers.get(key) !== watch) continue;
          const value = Object.hasOwn(result.values, key) ? result.values[key] : undefined;
          if (Object.is(watch.value, value)) continue;
          watch.value = value;
          for (const listener of [...watch.listeners]) listener(value);
        }
      }
      await delay(350, undefined, { signal, ref: false }).catch(() => {});
    }
  }

  function restart() {
    lifetime?.abort();
    lifetime = subscribers.size ? new AbortController() : undefined;
    const signal = lifetime?.signal;
    if (signal) queueMicrotask(() => read(signal));
  }
  return {
    subscribe(key, listener) {
      let watch = subscribers.get(key);
      if (!watch) {
        watch = { listeners: new Set() };
        subscribers.set(key, watch);
        restart();
      }
      watch.listeners.add(listener);
      listener(watch.value);
      return () => {
        if (!watch.listeners.delete(listener) || watch.listeners.size) return;
        subscribers.delete(key);
        if (!subscribers.size) restart();
      };
    },
  };
}
