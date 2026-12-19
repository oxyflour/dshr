// Node 24 wrapper around syntax-projection.js for the dedicated syntax libnode thread.
const root = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-primitives/lib/';
const byteLength = text => Buffer.byteLength(text, 'utf8');
const clock = () => performance.now();
const warm = Symbol('compile');
let pending;

function incremental(factory) {
  return options => {
    const cache = new Map();
    const engine = factory({ ...options, cache });
    const create = engine.createScanner.bind(engine);
    engine.createScanner = patterns => {
      if (incremental.ready) {
        const missing = patterns.filter(p => typeof p === 'string' && !cache.has(p));
        if (missing.length) {
          pending = { create, missing };
          throw warm;
        }
      }
      return create(patterns);
    };
    return engine;
  };
}

function openHighlighter() {
  return primitiveSyntax(name => __dshrNativeRead(root + name, ''), incremental);
}

async function render(operation, args) {
  const deadline = clock() + 30000;
  for (;;) {
    pending = undefined;
    let sliceEnd = clock() + 35;
    try {
      const result = await project(operation, args);
      if (!pending) return result;
    } catch (error) {
      if (error !== warm) throw error;
    }
    while (pending.missing.length) {
      if (clock() >= sliceEnd) {
        if (clock() > deadline) throw Error('Grammar compilation timed out');
        await new Promise(resolve => setImmediate(resolve));
        sliceEnd = clock() + 35;
      }
      pending.create([pending.missing.pop()]);
    }
    pending = undefined;
    if (clock() > deadline) throw Error('Grammar compilation timed out');
    await new Promise(resolve => setImmediate(resolve));
  }
}

globalThis.__dshrDispatch = (id, text) => {
  const envelope = JSON.parse(text);
  if (envelope.op !== 'msg') return;
  const { operation, args } = envelope.data;
  render(operation, args).then(
    value => __dshrNativeEmit(id, JSON.stringify({ value })),
    error => __dshrNativeEmit(id, JSON.stringify({ error: String(error) + '\n' + error?.stack })),
  );
};
