import { on, once } from 'node:events';

export async function projectionStream(connection, signal, streamId, receive) {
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
  try {
    await once(socket, 'open', { signal: lifetime });
    socket.send(JSON.stringify({ type: 'open', streamId, endpoint: 'session/control', payload: { args: {} } }));
    for await (const [message] of frames) {
      const frame = JSON.parse(message.data);
      if (frame.streamId !== streamId) continue;
      if (frame.type !== 'item' || !receive(frame.value)) return;
      if (frame.value?.type === 'baseline') clearTimeout(timeout);
    }
  } finally {
    clearTimeout(timeout);
    await frames.return();
    socket.close();
  }
}
