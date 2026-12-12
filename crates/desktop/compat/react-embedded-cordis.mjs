import realmSource from 'dshr:cordis-realm';
import { runnerPath, runnerDigest, themePath, themeDigest, preludeSource } from './react-cordis-bootstrap.mjs';

const realms = new Map();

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
