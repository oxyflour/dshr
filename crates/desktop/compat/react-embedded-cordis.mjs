import realmSource from 'dshr:cordis-realm';
import { runnerPath, runnerDigest, themePath, themeDigest, preludeSource } from './react-cordis-bootstrap.mjs';

const realms = new Map();
const streams = new Map();
let sequence = 0;

// Rust creates a separate JS context for each guest. Only serialized data crosses contexts.
globalThis.dshrGuestReply = (id, encoded) => {
  for (const output of JSON.parse(encoded)) realms.get(id)?.(output);
};
export function createCordisCompartment(archive, emit) {
  const id = ++sequence;
  dshrGuest(id, 'open', JSON.stringify([preludeSource, realmSource,
    archive.readText(runnerPath, runnerDigest), archive.readText(themePath, themeDigest)]));
  realms.set(id, emit);
  const clock = setInterval(() => dshrGuest(id, 'tick', ''), 16);
  function receive(message) {
    if (realms.has(id)) dshrGuest(id, 'input', JSON.stringify(message));
  }
  return {
    receive,
    project(key, value) {
      const encoded = JSON.stringify({ value });
      const size = 64 * 1024;
      for (let offset = 0; offset < encoded.length; offset += size) {
        receive({ kind: 'projectionPart', key, text: encoded.slice(offset, offset + size), last: offset + size >= encoded.length });
      }
    },
    close() {
      clearInterval(clock);
      if (realms.delete(id)) dshrGuest(id, 'close', '');
    },
  };
}

globalThis.dshrStreamReply = (id, text) => streams.get(id)?.(text);
export function projectionStream(connection, signal, streamId, receive) {
  signal.throwIfAborted();
  return new Promise(resolve => {
    const id = ++sequence;
    const timeout = setTimeout(close, 15000);
    function close() {
      if (!streams.delete(id)) return;
      clearTimeout(timeout);
      signal.removeEventListener('abort', close);
      dshrStream(id, '');
      resolve();
    }
    streams.set(id, text => {
      if (!text) return close();
      let frame;
      try { frame = JSON.parse(text); } catch { return close(); }
      if (frame.streamId !== streamId) return;
      if (frame.type !== 'item' || !receive(frame.value)) return close();
      if (frame.value?.type === 'baseline') clearTimeout(timeout);
    });
    signal.addEventListener('abort', close, { once: true });
    dshrStream(id, JSON.stringify(connection));
  });
}
