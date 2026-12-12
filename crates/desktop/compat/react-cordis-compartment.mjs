import { createHash } from 'node:crypto';
import { Script, createContext } from 'node:vm';
import { inspectDesktopArchive } from '../../../tools/dsh/desktop-asar.mjs';
import realmSource from 'dshr:cordis-realm';

const runnerPath = 'dsh/node_modules/@deepseek-ai/dsh-cordis-client-runner/lib/client.js';
const runnerDigest = 'cb8242bef68b6318e6a5534a760a396133638c802c753328981e87d108171b9d';
const themePath = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/lib/client.js';
const themeDigest = '6bf9c4c2c5b5e9bdd91dd0974c0a7e6d809945938626b4031cd29d28bff188df';
const parsed = new Script('dshrCordisReceive(dshrInput)', { filename: 'cordis-client-input.js' });
const drain = new Script('dshrCordisDrain()', { filename: 'cordis-client-output.js' });
const tick = new Script('dshrCordisTick()', { filename: 'cordis-client-timers.js' });
let realm;
const prelude = new Script(`{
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
}`, { filename: 'cordis-client-prelude.js' });

export function createCordisCompartment(archive, emit) {
  // The original browser evaluator is an API guard. Run it here with no
  // outer-realm React, callbacks, Node modules, console, or other handles.
  let context = createContext(Object.create(null), {
    name: 'DSH Cordis Client', microtaskMode: 'afterEvaluate', codeGeneration: { wasm: false },
  });
  const execute = (script, timeout = 100) => script.runInContext(context, { timeout });
  const originals = inspectDesktopArchive(archive, contents => [[runnerPath, runnerDigest], [themePath, themeDigest]]
    .map(([filename, digest]) => {
      const original = contents.readText(filename);
      if (createHash('sha256').update(original).digest('hex') !== digest) throw new Error(`Unexpected locked Client module ${filename}`);
      return new Script(original, { filename });
    }));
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
