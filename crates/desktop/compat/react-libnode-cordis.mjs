import { Script, createContext } from 'node:vm';
import realmSource from 'dshr:cordis-realm';
import { runnerPath, runnerDigest, themePath, themeDigest, preludeSource } from './react-cordis-bootstrap.mjs';

const parsed = new Script('dshrCordisReceive(dshrInput)', { filename: 'cordis-client-input.js' });
const drain = new Script('dshrCordisDrain()', { filename: 'cordis-client-output.js' });
const tick = new Script('dshrCordisTick()', { filename: 'cordis-client-timers.js' });
let realm;
const prelude = new Script(preludeSource, { filename: 'cordis-client-prelude.js' });

export function createCordisCompartment(archive, emit) {
  let context = createContext(Object.create(null), {
    name: 'DSH Cordis Client', microtaskMode: 'afterEvaluate', codeGeneration: { wasm: false },
  });
  const execute = (script, timeout = 100) => script.runInContext(context, { timeout });
  const originals = [[runnerPath, runnerDigest], [themePath, themeDigest]].map(([filename, digest]) => {
    const original = archive.readText(filename, digest);
    return new Script(original, { filename });
  });
  execute(prelude);
  realm ??= new Script(realmSource, { filename: 'cordis-client-realm.js' });
  execute(realm, 500);
  for (const original of originals) execute(original, 500);

  function close() {
    clearInterval(clock);
    context = undefined;
  }

  function collect() {
    const encoded = execute(drain);
    if (typeof encoded !== 'string' || encoded.length > 512 * 1024) throw new Error('Cordis Client frame is too large');
    for (const message of JSON.parse(encoded)) emit(message);
  }

  function run(work) {
    if (!context) return;
    try {
      work();
      collect();
    } catch (error) {
      close();
      emit({ kind: 'runtimeError', text: error?.message ?? 'Cordis Client stopped' });
    }
  }
  const clock = setInterval(() => run(() => execute(tick)), 16).unref();

  function deliver(message) {
    const encoded = JSON.stringify(message);
    if (encoded.length > 512 * 1024) throw new Error('Cordis Client request is too large');
    context.dshrInput = encoded;
    try { execute(parsed); }
    finally { delete context.dshrInput; }
  }

  return {
    receive(message) { run(() => deliver(message)); },
    project(key, value) {
      run(() => {
        const encoded = JSON.stringify({ value });
        const size = 64 * 1024;
        for (let offset = 0; offset < encoded.length; offset += size) {
          deliver({ kind: 'projectionPart', key, text: encoded.slice(offset, offset + size), last: offset + size >= encoded.length });
        }
      });
    },
    close,
  };
}
