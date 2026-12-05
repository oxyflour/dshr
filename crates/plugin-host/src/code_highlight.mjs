import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const release = '0.2.2-rc.5';
const assets = join(process.argv[1], 'node_modules/@deepseek-ai/dsh-web-frontend/dist/assets');
const entryName = 'index-Ciz7DZxv.js';
const vendorName = 'vendor-BUMdD3V7.js';
const syntaxLimit = 32 * 1024;
const diffLimit = 256 * 1024;
let engine;

async function openHighlighter() {
  const [entry, vendor, manifest] = await Promise.all([
    readFile(join(assets, entryName), 'utf8'),
    readFile(join(assets, vendorName)),
    readFile(join(process.argv[1], '../package.json'), 'utf8'),
  ]);
  const desktop = JSON.parse(manifest);
  if (desktop.version !== release || desktop.dshBuildCommit !== '3f85d888b1297107937d9bd5b853f7e733e179a4') {
    throw Error('The syntax worker requires the locked Desktop release');
  }
  const digest = source => createHash('sha256').update(source).digest('hex');
  if (digest(entry) !== '65411dabad4de33466b12643cf30376d3d41ea1b7ce10ce329e97c89992d308b'
    || digest(vendor) !== '7675048a90d0419365a342c4eb81713aa8582b82a76b08ba2a8fc27160575265') {
    throw Error('The Desktop syntax bundle differs from the locked build');
  }
  // Read the verified language registry, tokenizer and diff projection without
  // mounting the browser application. Imports do not need browser CSS preloading.
  const section = (from, to) => entry.slice(entry.indexOf(from), entry.indexOf(to));
  const isolated = section('const qZ=[lC,cC,uC];', 'function cB(e)')
    .replace(/import\("(\.\/langs\/[A-Za-z0-9_-]+\.js)"\)/gu, (_, path) =>
      `import(${JSON.stringify(pathToFileURL(join(assets, path)).href)})`);
  const vendorUrl = JSON.stringify(pathToFileURL(join(assets, vendorName)).href);
  const module = `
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
  // The shared vendor bundle initializes an HTML entity decoder alongside
  // Shiki. That decoder is unused during tokenization.
  globalThis.document = { compatMode: 'CSS1Compat', createElement(tag) {
    if (tag !== 'i') throw Error('The syntax bundle tried to create browser UI');
    return {};
  } };
  try {
    return await import(`data:text/javascript;base64,${Buffer.from(module).toString('base64')}`);
  } finally {
    delete globalThis.document;
  }
}

async function spans(code, language) {
  if (typeof code !== 'string' || typeof language !== 'string' || Buffer.byteLength(code) > syntaxLimit) return [];
  const { tokenize } = await (engine ??= openHighlighter());
  const rows = await tokenize(code, language);
  const lines = code.split('\n');
  let offset = 0;
  const result = [];
  for (const [index, tokens] of rows.entries()) {
    const line = lines[index];
    if (line === undefined || tokens.map(token => token.content).join('') !== line) return [];
    appendSpans(result, tokens, offset);
    offset += Buffer.byteLength(line) + 1;
  }
  return result;
}

function appendSpans(result, tokens, offset) {
  for (const token of tokens) {
    const size = Buffer.byteLength(token.content);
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
  if (typeof code !== 'string' || Buffer.byteLength(code) > diffLimit) return null;
  const { unifiedDiff } = await (engine ??= openHighlighter());
  const rows = await unifiedDiff(code, Buffer.byteLength(code) <= syntaxLimit);
  return rows.map(({ kind, marker, body, tokens }) => {
    const spans = [];
    if (tokens?.map(token => token.text).join('') === body) {
      appendSpans(spans, tokens.map(token => ({ content: token.text, color: token.style.color })), 0);
    }
    return { kind, ...(marker ? { marker } : {}), ...(spans.length ? { spans } : {}) };
  });
}

await serveExecutor(async (operation, args) => {
  if (operation === 'hello') return { dsh: release, cordis: '4.1.0' };
  if (operation === 'code/highlight') return spans(args.code, args.language);
  if (operation === 'code/diff') return diffRows(args.code);
  if (operation === 'code/math') {
    if (typeof args.tex !== 'string' || Buffer.byteLength(args.tex) > 8192 || typeof args.display !== 'boolean') return null;
    const { typeset } = await (engine ??= openHighlighter());
    return typeset(args.tex, args.display);
  }
  throw Error('Unsupported Desktop syntax operation');
}, () => {});
