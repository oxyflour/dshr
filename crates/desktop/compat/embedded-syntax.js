// Only verified static assets are executable. Source text, language IDs and
// formula input are always passed as data, never interpolated into the module.
function openHighlighter() {
  const root = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-primitives/lib/';
  return primitiveSyntax(name => dshrRead(root + name, ''), incremental);
}

// Building a cold scanner can take longer than the tokenizer's line budget.
// Compile its real expressions in small batches using the vendor's cache and
// retry the projection only after that scanner is ready. No partial tokens
// are sent to GPUI. Yield between batches so other clients can render.
let resume;
const warm = Symbol('compile');
const clock = () => dshrNow();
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
        await new Promise(resolve => { resume = resolve; });
        sliceEnd = clock() + 35;
      }
      pending.create([pending.missing.pop()]);
    }
    pending = undefined;
    if (clock() > deadline) throw Error('Grammar compilation timed out');
    await new Promise(resolve => { resume = resolve; });
  }
}

const byteLength = text => dshrBytes(text, false).length;
globalThis.dshrReceive = raw => {
  const { operation, args } = JSON.parse(raw);
  render(operation, args).then(value => dshrEmit(JSON.stringify({ value })),
    error => dshrEmit(JSON.stringify({ error: String(error) + '\n' + error?.stack })));
};
globalThis.dshrTick = () => {
  const next = resume;
  resume = undefined;
  next?.();
};
globalThis.dshrClose = () => { resume = undefined; };
globalThis.dshrWait = () => resume ? 0 : -1;
