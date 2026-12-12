import { projectionStream } from './react-projection-stream.mjs';
import { setTimeout as delay } from 'node:timers/promises';

export async function followSessionProjections(connection, sessionId, signal, publish) {
  signal.throwIfAborted();
  const streamId = 'gpui-projections';
  const watermarks = new Map();
  let values;

  return projectionStream(connection, signal, streamId, value => {
    if (value?.type === 'baseline') {
      const sessions = value.value?.projections;
      const baseline = sessions && Object.hasOwn(sessions, sessionId) ? sessions[sessionId] : undefined;
      if (!Number.isSafeInteger(baseline?.asOfSeq) || !baseline.values
        || typeof baseline.values !== 'object' || Array.isArray(baseline.values)) return;
      values = baseline.values;
      watermarks.clear();
      for (const key of Object.keys(values)) watermarks.set(key, baseline.asOfSeq);
      publish(values);
    } else if (values !== undefined && value?.type === 'projection' && value.sessionId === sessionId) {
      const { seq, changes } = value;
      if (!Number.isSafeInteger(seq) || !Array.isArray(changes)) return true;
      const next = Object.assign(Object.create(null), values);
      let accepted = false;
      for (const { key, val } of changes) if (typeof key === 'string' && seq > (watermarks.get(key) ?? -Infinity)) {
        watermarks.set(key, seq);
        accepted = true;
        if (val === undefined) delete next[key];
        else next[key] = val;
      }
      if (accepted) {
        values = next;
        publish(values);
      }
    }
    return true;
  });
}

export function createSessionProjectionReader(sessionId, connect) {
  const subscribers = new Map();
  let lifetime;
  let snapshot;
  const valueAt = (values, key) => values && Object.hasOwn(values, key) ? values[key] : undefined;

  function publish(values) {
    const before = snapshot;
    snapshot = values;
    for (const [key, listeners] of subscribers) {
      const next = valueAt(values, key);
      if (!Object.is(valueAt(before, key), next)) for (const listener of [...listeners]) listener(next);
    }
  }

  async function read(signal) {
    while (!signal.aborted) {
      try {
        const connection = await connect(signal);
        if (connection && !signal.aborted) await followSessionProjections(connection, sessionId, signal, values => {
          if (!signal.aborted) publish(values);
        });
      } catch {
        // A restarted Host reseeds the current subscriptions from its next baseline.
      }
      if (signal.aborted) return;
      await delay(1500, undefined, { signal, ref: false }).catch(() => {});
    }
  }

  return {
    subscribe(key, listener) {
      const listeners = subscribers.get(key) ?? new Set();
      subscribers.set(key, listeners);
      listeners.add(listener);
      listener(valueAt(snapshot, key));
      if (!lifetime) {
        lifetime = new AbortController();
        void read(lifetime.signal);
      }
      return () => {
        listeners.delete(listener);
        if (!listeners.size) subscribers.delete(key);
        if (!subscribers.size) {
          lifetime?.abort();
          lifetime = undefined;
          snapshot = undefined;
        }
      };
    },
  };
}
