// Only verified static assets are executable. Source text, language IDs and
// formula input are always passed as data, never interpolated into the module.
const assets = 'dsh/node_modules/@deepseek-ai/dsh-web-frontend/dist/assets/';
const modules = new Map();
const vendorName = 'vendor-BUMdD3V7.js';

function load(name) {
  if (modules.has(name)) return modules.get(name);
  if (name !== vendorName && !/^langs\/[\w-]+\.js$/.test(name)) throw Error('Unknown grammar');
  let source = dshrRead(assets + name, '');
  // Locked chunks have a static import prefix and one named export list.
  // Resolve dependencies in this context only, without a process-wide loader.
  const bindings = [];
  while (source.startsWith('import')) {
    const match = /^import(?: ([\w$]+) from|\{([^}]+)\}from)?"(\.\.?\/[\w-]+\.js)";/.exec(source);
    if (!match) throw Error('Unexpected import in ' + name);
    const [, alias, named, path] = match;
    const dependency = load(path.startsWith('../') ? path.slice(3) : 'langs/' + path.slice(2));
    if (alias) bindings.push([alias, dependency.default]);
    if (named) for (const pair of named.split(',')) {
      const [key, local] = pair.split(' as ');
      bindings.push([local, dependency[key]]);
    }
    source = source.slice(match[0].length);
  }
  const end = source.lastIndexOf('export{');
  if (end < 0) throw Error('Missing grammar exports');
  const result = source.slice(end + 7, source.indexOf('}', end)).split(',').map(pair => {
    const [value, key] = pair.split(' as ');
    return (key || value) + ':' + value;
  });
  const factory = new Function(...bindings.map(([id]) => id),
    '"use strict";' + source.slice(0, end) + '\nreturn {' + result.join(',') + '};');
  const exports = factory(...bindings.map(([, value]) => value));
  modules.set(name, exports);
  return exports;
}

function openHighlighter() {
  if (globalThis.dshrClients03) {
    const root = 'dsh/node_modules/@deepseek-ai/dsh-client-ui-primitives/lib/';
    return primitiveSyntax(name => dshrRead(root + name, ''), incremental);
  }
  const entry = dshrRead(assets + 'index-Ciz7DZxv.js', '');
  globalThis.document = { compatMode: 'CSS1Compat', createElement(tag) {
    if (tag !== 'i') throw Error('Unexpected browser API in syntax module');
    return {};
  } };
  try {
    const vendor = load(vendorName);
    const source = syntaxSource(entry, 'vendor', path => 'load(' + JSON.stringify(path.slice(2)) + ')');
    const body = source.replace(/import \{.*?\} from vendor;/,
      'const {c:tC, a:nC, b:rC, o:aC, p:lC, s:cC, q:uC, k:katex} = vendor;')
      // The browser schedules a warm-up. Ji() initializes lazily on first use.
      .replace('setTimeout(()=>{Ji()},0).unref?.();', '')
      // QuickJS accepts the vendor Unicode Sets feature probe but rejects
      // generated v-mode expressions. Ask Oniguruma-to-ES for u-mode output.
      .replace('aC(e,{lazyCompileLength', 'aC(e,{target:"ES2018",lazyCompileLength')
      .replaceAll('import.meta.url', 'undefined')
      .replace('const highlighter = Ji();', 'const highlighter = Ji(); incremental.ready = true;')
      .replace('nB=nC(', 'nB=incremental(nC)(')
      .replaceAll('export ', '');
    return new Function('vendor', 'load', 'incremental', '"use strict";' + body +
      '\nreturn {tokenize, unifiedDiff, typeset};')(vendor, load, incremental);
  } finally {
    delete globalThis.document;
  }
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
