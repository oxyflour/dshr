const syntaxLimit = 32 * 1024;
const diffLimit = 256 * 1024;
let engine;

// 0.3 ships Shiki, KaTeX and diff fences in the primitives Client. Register
// only its grammar chunks, never the main component factory or a Web application.
function primitiveSyntax(read, incremental) {
  const entry = read('client.js');
  const section = (start, end) => {
    const from = entry.indexOf(start);
    const to = entry.indexOf(end, from);
    if (from < 0 || to < 0) throw Error('Missing verified syntax section ' + start);
    return entry.slice(from, to);
  };
  const factories = new Map();
  const cache = new Map();
  const loader = { load({ id, chunk, factory }) {
    if (id !== '@deepseek-ai/dsh-client-ui-primitives' || !/^client\.[\w-]+\.js$/.test(chunk)) {
      throw Error('Unexpected syntax module');
    }
    factories.set('./' + chunk, factory);
  } };
  function register(source) {
    new Function('window', '"use strict";' + source)({ __ModuleLoader__: loader });
  }
  function load(key) {
    if (!/^\.\/client\.[\w-]+\.js$/.test(key)) throw Error('Invalid grammar path');
    if (cache.has(key)) return cache.get(key);
    if (!factories.has(key)) register(read(key.slice(2)));
    const value = factories.get(key)(load);
    cache.set(key, value);
    return value;
  }
  load.async = async key => load(key);
  register(entry.slice(0, entry.lastIndexOf('window.__ModuleLoader__.load(')));
  let shiki = section('var ShikiError=', 'if(typeof requestIdleCallback===');
  const needsEs2018Regex = !new RegExp('(?i:^(get|post))', 'dgv').test('GET');
  if (incremental || needsEs2018Regex) {
    // Embedded runtimes or V8 13.6 builds with broken (?i:...) + v-flag bytecode need ES2018 output.
    shiki = shiki.replace('defaultJavaScriptRegexConstructor(pattern,{lazyCompileLength:',
      'defaultJavaScriptRegexConstructor(pattern,{target:"ES2018",lazyCompileLength:');
  }
  if (incremental) {
    shiki = shiki.replace('const regexEngine=createJavaScriptRegexEngine(',
      'const regexEngine=incremental(createJavaScriptRegexEngine)(');
  }
  const api = new Function('require', 'incremental', '"use strict";' +
    section('const require_rolldown_runtime=require(', 'let react_jsx_runtime=require(') +
    shiki + section('function highlightLines(', 'function useCodeHighlighter(') +
    section('const DIFF_META_PREFIXES=', 'var CodeBlock_module_css_default=') +
    ';return {highlighter, grammarForHint, LAZY_GRAMMARS, TOKENIZE_MAX_LINE_LENGTH, parseDiffFence, diffFenceTokens};'
  )(load, incremental);
  async function ensure(language) {
    const resolved = api.grammarForHint(language);
    if (!resolved) return;
    const highlighter = api.highlighter();
    if (incremental) incremental.ready = true;
    if (!highlighter.getLoadedLanguages().includes(resolved)) {
      const grammar = await api.LAZY_GRAMMARS.get(resolved)();
      highlighter.loadLanguageSync(grammar.default);
    }
    return resolved;
  }
  let katex;
  return {
    async tokenize(code, language) {
      const lang = await ensure(language);
      return lang ? api.highlighter().codeToTokens(code, {
        lang, theme: 'css-variables', tokenizeMaxLineLength: api.TOKENIZE_MAX_LINE_LENGTH,
      }).tokens : [];
    },
    async unifiedDiff(code, highlight) {
      const patch = api.parseDiffFence(code.endsWith('\n') ? code.slice(0, -1) : code);
      let colors;
      if (highlight) {
        for (const language of new Set(patch.languages.values())) await ensure(language);
        colors = api.diffFenceTokens(patch);
      }
      return patch.rows.map((row, index) => ({ ...row, tokens: colors?.get(index) }));
    },
    typeset(tex, displayMode) {
      katex ??= new Function('"use strict";' + section('var ParseError=class ParseError', 'const parsingKatex=katex;')
        + ';return katex;')();
      const settings = { displayMode, output: 'mathml', trust: false, maxSize: 24 };
      try {
        return katex.renderToString(tex, { ...settings, throwOnError: true });
      } catch {
        return katex.renderToString(tex, { ...settings, strict: 'ignore', throwOnError: false });
      }
    },
  };
}

function syntaxSource(entry, vendorUrl, lazy) {
  // Read the verified language registry, tokenizer and diff projection without
  // mounting the browser application. Imports do not need browser CSS preloading.
  const section = (from, to) => entry.slice(entry.indexOf(from), entry.indexOf(to));
  const isolated = section('const qZ=[lC,cC,uC];', 'function cB(e)')
    .replace(/import\("(\.\/langs\/[A-Za-z0-9_-]+\.js)"\)/gu, (_, path) => lazy(path));
  return `
    import {c as tC, a as nC, b as rC, o as aC, p as lC, s as cC, q as uC, k as katex} from ${vendorUrl};
    const ke = load => load();
    const __vite__mapDeps = () => [];
    ${isolated}
    const ${section('Fw=new Map(Object.entries', 'const qT=')}
    ${section('const OW=new Set(["diff","patch"]);', 'const UW=')}
    async function ensureLanguage(language) {
      const resolved = Md(language);
      if (resolved === undefined) return;
      const highlighter = Ji();
      if (!highlighter.getLoadedLanguages().includes(resolved)) {
        const grammar = await QZ.get(resolved)();
        highlighter.loadLanguageSync(grammar.default);
      }
      return resolved;
    }
    export async function tokenize(code, language) {
      const resolved = await ensureLanguage(language);
      if (resolved === undefined) return [];
      return Ji().codeToTokens(code, { lang: resolved, theme: 'css-variables', tokenizeMaxLineLength: Lp }).tokens;
    }
    export async function unifiedDiff(code, highlight) {
      const patch = AW(code.endsWith('\\n') ? code.slice(0, -1) : code);
      let colors;
      if (highlight) {
        try {
          for (const language of new Set(patch.languages.values())) await ensureLanguage(language);
          colors = RW(patch);
        } catch {
          // Row classification remains available when a grammar cannot be loaded.
        }
      }
      return patch.rows.map((row, index) => ({ ...row, tokens: colors?.get(index) }));
    }
    export function typeset(tex, displayMode) {
      const settings = { displayMode, output: 'mathml', trust: false, maxSize: 24 };
      try {
        return katex.renderToString(tex, { ...settings, throwOnError: true });
      } catch {
        return katex.renderToString(tex, { ...settings, strict: 'ignore', throwOnError: false });
      }
    }
  `;
}

async function spans(code, language) {
  if (typeof code !== 'string' || typeof language !== 'string' || byteLength(code) > syntaxLimit) return [];
  const { tokenize } = await (engine ??= openHighlighter());
  const rows = await tokenize(code, language);
  const lines = code.split('\n');
  let offset = 0;
  const result = [];
  for (const [index, tokens] of rows.entries()) {
    const line = lines[index];
    if (line === undefined || tokens.map(token => token.content).join('') !== line) return [];
    appendSpans(result, tokens, offset);
    offset += byteLength(line) + 1;
  }
  return result;
}

function appendSpans(result, tokens, offset) {
  for (const token of tokens) {
    const size = byteLength(token.content);
    const color = /^var\(--shiki-token-([a-z-]+)\)$/u.exec(token.color)?.[1] ?? '';
    const style = token.fontStyle > 0 ? token.fontStyle : 0;
    if (size > 0 && (color || style)) {
      const previous = result.at(-1);
      if (previous?.[1] === offset && previous[2] === color && previous[3] === style) previous[1] += size;
      else result.push([offset, offset + size, color, style]);
    }
    offset += size;
  }
}

async function diffRows(code) {
  if (typeof code !== 'string' || byteLength(code) > diffLimit) return null;
  const { unifiedDiff } = await (engine ??= openHighlighter());
  const rows = await unifiedDiff(code, byteLength(code) <= syntaxLimit);
  return rows.map(({ kind, marker, body, tokens }) => {
    const spans = [];
    if (tokens?.map(token => token.text).join('') === body) {
      appendSpans(spans, tokens.map(token => ({ content: token.text, color: token.style.color })), 0);
    }
    return { kind, ...(marker ? { marker } : {}), ...(spans.length ? { spans } : {}) };
  });
}

async function project(operation, args) {
  if (operation === 'code/highlight') return spans(args.code, args.language);
  if (operation === 'code/diff') return diffRows(args.code);
  if (operation === 'code/math') {
    if (typeof args.tex !== 'string' || byteLength(args.tex) > 8192 || typeof args.display !== 'boolean') return null;
    const { typeset } = await (engine ??= openHighlighter());
    return typeset(args.tex, args.display);
  }
  throw Error('Unsupported Desktop syntax operation');
}
