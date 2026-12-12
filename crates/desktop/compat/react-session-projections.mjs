import { on, once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';

export async function followSessionProjections(connection, sessionId, signal, publish) {
  signal.throwIfAborted();
  const origin = new URL(connection.origin);
  const headers = { cookie: connection.cookie, origin: origin.origin };
  const address = new URL('/api/remote.mux', origin);
  address.protocol = origin.protocol === 'https:' ? 'wss:' : 'ws:';
  const closed = new AbortController();
  const lifetime = AbortSignal.any([signal, closed.signal]);
  const socket = new WebSocket(address, { headers });
  socket.addEventListener('close', () => closed.abort(), { once: true });
  socket.addEventListener('error', () => closed.abort(), { once: true });
  const frames = on(socket, 'message', { signal: lifetime });
  const timeout = setTimeout(() => closed.abort(), 15000).unref();
  const streamId = 'gpui-projections';
  const watermarks = new Map();
  let values;

  try {
    await once(socket, 'open', { signal: lifetime });
    socket.send(JSON.stringify({ type: 'open', streamId, endpoint: 'session/control', payload: { args: {} } }));
    for await (const [message] of frames) {
      const frame = JSON.parse(message.data);
      if (frame.streamId !== streamId) continue;
      if (frame.type !== 'item') return;
      if (frame.value?.type === 'baseline') {
        const sessions = frame.value.value?.projections;
        const baseline = sessions && Object.hasOwn(sessions, sessionId) ? sessions[sessionId] : undefined;
        if (!Number.isSafeInteger(baseline?.asOfSeq) || !baseline.values
          || typeof baseline.values !== 'object' || Array.isArray(baseline.values)) return;
        values = baseline.values;
        watermarks.clear();
        for (const key of Object.keys(values)) watermarks.set(key, baseline.asOfSeq);
        clearTimeout(timeout);
        publish(values);
      } else if (values !== undefined && frame.value?.type === 'projection' && frame.value.sessionId === sessionId) {
        const { seq, changes } = frame.value;
        if (!Number.isSafeInteger(seq) || !Array.isArray(changes)) continue;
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
    }
  } finally {
    clearTimeout(timeout);
    await frames.return();
    socket.close();
  }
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
