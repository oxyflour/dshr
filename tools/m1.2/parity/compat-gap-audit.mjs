import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Script } from 'node:vm';
import { inspectDesktopArchive } from '../../dsh/desktop-asar.mjs';
import { createStyleEngine } from '../../../crates/desktop/compat/react-css.mjs';
import { auditSingleSnapshot } from './bbox-parity.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const COMPAT_DIR = join(ROOT, 'crates/desktop/compat');
const DEFAULT_DSH = join(ROOT, 'target/debug/dsh-0.3.0-rc.5/DeepSeek Harness.exe');
const DEFAULT_PARITY_DIR = join(ROOT, '.tmp/desktop-parity/ae71009463c24deea0f00ddd3e59bd34/output');
const PROBE_DIR = join(ROOT, 'target/gpuix-approval-probe');

function resolveArchivePath() {
  const exe = process.env.DSHR_DESKTOP_DSH || DEFAULT_DSH;
  const archive = join(dirname(exe), 'resources', 'app.asar');
  if (!existsSync(archive)) {
    throw new Error(`app.asar not found at ${archive} (set DSHR_DESKTOP_DSH)`);
  }
  return archive;
}

function extractPrimitiveRefs(source) {
  const refs = new Set();
  const reqVars = new Set();
  for (const m of source.matchAll(/(?:const|let|var)\s+([A-Za-z0-9_$]+)\s*=\s*[A-Za-z0-9_$]+\(\s*["']@deepseek-ai\/dsh-client-ui-primitives(?:\/client)?["']\s*\)/g)) {
    reqVars.add(m[1]);
  }
  for (const m of source.matchAll(/\{([^{}]+)\}\s*=\s*[A-Za-z0-9_$]+\(\s*["']@deepseek-ai\/dsh-client-ui-primitives(?:\/client)?["']\s*\)/g)) {
    for (const part of m[1].split(',')) {
      const name = part.trim().split(/\s*:\s*/)[0]?.trim();
      if (name && /^[A-Za-z_$][\w$]*$/.test(name)) refs.add(name);
    }
  }
  for (const v of reqVars) {
    const escaped = v.replace(/\$/g, '\\$');
    const dotRe = new RegExp(`\\b${escaped}\\.([A-Za-z_$][\\w$]*)`, 'g');
    for (const m of source.matchAll(dotRe)) refs.add(m[1]);
  }
  return refs;
}

async function runRuntimeWorkspaceAudit(archivePath) {
  const require = createRequire(join(PROBE_DIR, 'package.json'));
  const { build } = require('esbuild');
  const modules = join(PROBE_DIR, 'node_modules');
  const tempDir = mkdtempSync(join(tmpdir(), 'dshr-compat-audit-'));
  const entryPath = join(tempDir, 'entry.mjs');
  const outPath = join(tempDir, 'bundle.cjs');
  const reconcilerOnly = {
    name: 'reconciler-only',
    setup(builder) {
      builder.onResolve({ filter: /^@gpuix\/react$/ }, () => ({ path: 'reconciler', namespace: 'dshr-gpuix' }));
      builder.onLoad({ filter: /.*/, namespace: 'dshr-gpuix' }, () => ({
        contents: "export { createRoot, flushSync } from './reconciler.js';",
        resolveDir: join(modules, '@gpuix/react/dist/reconciler'),
      }));
    },
  };
  const stubDesktopDeps = {
    name: 'stub-desktop-deps',
    setup(builder) {
      builder.onResolve({ filter: /^@deepseek-ai\/cordis$/ }, () => ({ path: join(COMPAT_DIR, 'react-cordis-context.mjs') }));
      builder.onResolve({ filter: /^@deepseek-ai\/cordis-plugin-timer$/ }, () => ({ path: 'timer', namespace: 'dshr-cordis' }));
      builder.onLoad({ filter: /^timer$/, namespace: 'dshr-cordis' }, () => ({ contents: 'export default function Timer() {}' }));
      builder.onResolve({ filter: /^dshr:cordis-realm$/ }, () => ({ path: 'realm', namespace: 'dshr-cordis-realm' }));
      builder.onLoad({ filter: /^realm$/, namespace: 'dshr-cordis-realm' }, () => ({ contents: '', loader: 'text' }));
      builder.onResolve({ filter: /^dshr:shortcut-protocol$/ }, () => ({ path: 'protocol', namespace: 'dshr-shortcuts' }));
      builder.onLoad({ filter: /^protocol$/, namespace: 'dshr-shortcuts' }, () => ({ contents: [
        'export const effectiveShortcuts = () => [];',
        'export const normalizeBinding = v => v;',
        'export const parseShortcutDefinitions = () => [];',
        'export const parseShortcutDocument = () => ({ bindings: {}, errors: [] });',
        'export const presentBinding = v => String(v ?? "");',
      ].join('\n') }));
      builder.onResolve({ filter: /^react$/ }, () => ({ path: join(modules, 'react/index.js') }));
      builder.onResolve({ filter: /^react\/jsx-runtime$/ }, () => ({ path: join(modules, 'react/jsx-runtime.js') }));
      builder.onResolve({ filter: /^react-dom$/ }, () => ({ path: join(modules, 'react-dom/index.js') }));
      builder.onResolve({ filter: /^react-reconciler/ }, args => ({ path: require.resolve(args.path) }));
      builder.onResolve({ filter: /^scheduler/ }, args => ({ path: require.resolve(args.path) }));
    },
  };
  const runnerCode = `
process.noAsar = true;
import { createReactHost } from ${JSON.stringify(join(COMPAT_DIR, 'react-host.mjs'))};
import { createWorkspaceClient } from ${JSON.stringify(join(COMPAT_DIR, 'react-workspace.mjs'))};
import { workspaceSnapshot } from ${JSON.stringify(join(COMPAT_DIR, 'react-test-worker.mjs'))};

const archivePath = process.argv[2];
const host = createReactHost(archivePath, () => {}, () => {}, { audit: true });
const providedPrimitives = Object.keys(host.primitives ?? {}).sort();
const workspaceClient = createWorkspaceClient(host, archivePath);
const sessionData = {
  phase: 'ready',
  ids: ['owner'],
  byId: { owner: { id: 'owner', title: 'Audit Session', cwd: 'C:/workspace', retainedBy: { mainView: 1 }, updatedAt: 1, blank: false } },
  projectionsBySession: {},
};
const states = [
  workspaceSnapshot({
    selected: 'owner',
    sessions: sessionData,
    sessionHeader: { session: 'owner', hideChrome: false, view: 'chat', tabs: true, trajectoryEnabled: true },
    subagentCatalog: {
      session: 'owner', enabled: true, running: ['one'],
      projections: { owner: { state: 'ready', values: { subagentCatalog: [{ id: 'one', label: 'Helper', name: 'one', createdAt: 1, mode: 'continuable' }] } } },
      team: null,
      entries: [{ id: 'one', label: 'Helper', name: 'one', createdAt: 1, mode: 'continuable' }],
    },
    rightSidebar: { open: true, session: 'owner', activeKind: 'guide' },
  }),
  workspaceSnapshot({
    selected: 'owner',
    sessions: sessionData,
    rightSidebar: { open: true, session: 'owner', activeKind: 'files', folder: '' },
  }),
  workspaceSnapshot({
    selected: 'owner',
    sessions: sessionData,
    rightSidebar: { open: true, session: 'owner', activeKind: 'terminal', terminal: { current: 't1', tabs: [{ id: 't1', name: 'cmd.exe' }], shells: [] } },
  }),
  workspaceSnapshot({
    selected: 'owner',
    sessions: sessionData,
    rightSidebar: { open: true, session: 'owner', activeKind: 'document', document: { title: 'README.md' } },
  }),
  workspaceSnapshot({
    selected: 'owner',
    sessions: sessionData,
    settings: { open: true, section: 'general' },
  }),
];
let runtimeError = null;
try {
  workspaceClient.receive({
    kind: 'show',
    serial: 1,
    session: 'owner',
    workspace: 'C:/workspace',
    dark: false,
    viewportWidth: 1280,
    viewportHeight: 800,
    fontSize: 14,
    snapshot: states[0],
  });
  for (let i = 1; i < states.length; i++) {
    workspaceClient.receive({ kind: 'update', serial: 1, snapshot: states[i] });
  }
} catch (err) {
  runtimeError = err?.stack ?? err?.message ?? String(err);
}
const report = host.getAuditReport();
host.close();
process.stdout.write(JSON.stringify({ providedPrimitives, runtimeError, report }));
process.exit(0);
`;
  try {
    mkdirSync(tempDir, { recursive: true });
    writeFileSync(entryPath, runnerCode, 'utf8');
    await build({
      entryPoints: [entryPath],
      outfile: outPath,
      bundle: true,
      platform: 'node',
      format: 'cjs',
      target: 'node24',
      logLevel: 'silent',
      plugins: [reconcilerOnly, stubDesktopDeps],
    });
    const executable = process.env.DSHR_DESKTOP_DSH || DEFAULT_DSH;
    const stdout = execFileSync(executable, [outPath, archivePath], {
      cwd: ROOT,
      env: { ...process.env, ELECTRON_RUN_AS_NODE: '1' },
      encoding: 'utf8',
      maxBuffer: 32 * 1024 * 1024,
      windowsHide: true,
    });
    return JSON.parse(stdout);
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

function splitTopLevelTokens(value, separator = ' ') {
  const parts = [];
  let paren = 0;
  let bracket = 0;
  let start = 0;
  for (let i = 0; i < value.length; i++) {
    const ch = value[i];
    if (ch === '(') paren++;
    else if (ch === ')') paren = Math.max(0, paren - 1);
    else if (ch === '[') bracket++;
    else if (ch === ']') bracket = Math.max(0, bracket - 1);
    else if (paren === 0 && bracket === 0 && (separator === ' ' ? /\s/.test(ch) : ch === separator)) {
      const part = value.slice(start, i).trim();
      if (part) parts.push(part);
      start = i + 1;
    }
  }
  const tail = value.slice(start).trim();
  if (tail) parts.push(tail);
  return parts;
}

function isSupportedGridTrackToken(rawToken) {
  const tok = rawToken.trim();
  if (!tok || tok === 'none' || tok === 'auto' || tok === 'min-content' || tok === 'max-content' || tok === '0') {
    return true;
  }
  if (tok.startsWith('[') && tok.endsWith(']')) return true;
  const lower = tok.toLowerCase();
  if (/^[\d.]+(?:px|rem|em|ch|lh|%|fr)$/.test(lower)) return true;
  if (lower.startsWith('minmax(') && lower.endsWith(')')) {
    const parts = splitTopLevelTokens(tok.slice(7, -1), ',');
    return parts.length === 2 && parts.every(isSupportedGridTrackToken);
  }
  if (lower.startsWith('fit-content(') && lower.endsWith(')')) {
    const inner = tok.slice(12, -1).trim();
    return /^[\d.]+(?:px|rem|em|ch|lh|%)$/i.test(inner) || /^(?:calc|min|max|clamp)\(/i.test(inner);
  }
  if (lower.startsWith('repeat(') && lower.endsWith(')')) {
    const parts = splitTopLevelTokens(tok.slice(7, -1), ',');
    if (parts.length !== 2) return false;
    const count = parts[0].trim().toLowerCase();
    if (count !== 'auto-fill' && count !== 'auto-fit' && !/^[1-9]\d*$/.test(count)) return false;
    const subTracks = splitTopLevelTokens(parts[1], ' ');
    return subTracks.length > 0 && subTracks.every(isSupportedGridTrackToken);
  }
  if (/^(?:calc|min|max|clamp|var)\(/i.test(lower) && lower.endsWith(')')) {
    return true;
  }
  return false;
}

function auditGridTracksInSheets(sheets) {
  const subgridCount = [];
  const nonSubgridUnparsed = [];
  let declarationsScanned = 0;
  for (const { pkg, text } of sheets) {
    for (const m of text.matchAll(/\b(grid-template-(?:columns|rows))\s*:\s*([^;}]+)/gi)) {
      const prop = m[1].toLowerCase();
      const value = m[2].replace(/\s*!important\s*$/i, '').trim();
      if (!value || value.toLowerCase() === 'none') continue;
      declarationsScanned++;
      if (value.toLowerCase() === 'subgrid') {
        subgridCount.push({ pkg, prop, value });
        continue;
      }
      const tokens = splitTopLevelTokens(value, ' ');
      for (const tok of tokens) {
        if (!isSupportedGridTrackToken(tok)) {
          nonSubgridUnparsed.push({ pkg, prop, token: tok, value });
        }
      }
    }
  }
  return {
    declarationsScanned,
    subgridCount: subgridCount.length,
    nonSubgridUnparsed,
  };
}

function runStaticArchiveAudit(archivePath, providedPrimitivesSet) {
  return inspectDesktopArchive(archivePath, archive => {
    const scopeDir = archive.list('dsh/node_modules/@deepseek-ai');
    const clientPkgs = scopeDir.filter(name => name.startsWith('dsh-client-'));
    const uiPkgs = scopeDir.filter(name => name.startsWith('dsh-client-ui-'));
    const allBundles = [];
    const allSheets = [];
    const missingMap = new Map();
    const usageCount = new Map();
    const pkgSheetsSummary = [];
    const parseErrors = [];

    for (const pkg of clientPkgs) {
      const relPath = `dsh/node_modules/@deepseek-ai/${pkg}/lib/client.js`;
      if (!archive.entry(relPath)) continue;
      const source = archive.readText(relPath);
      const isUiPkg = pkg.startsWith('dsh-client-ui-');
      if (isUiPkg) allBundles.push(pkg);

      let published;
      try {
        new Script(source, { filename: relPath }).runInNewContext({
          window: { __ModuleLoader__: { load(bundle) { published = bundle; } } },
        });
      } catch (err) {
        if (isUiPkg) parseErrors.push({ pkg, error: err?.message ?? String(err) });
      }
      const sheets = published?.meta?.()?.stylesheets ?? {};
      let count = 0;
      for (const sheet of Object.values(sheets)) {
        try {
          const text = sheet.text({ asset: id => 'dshr-asset:' + encodeURIComponent(id) });
          if (text) {
            allSheets.push({ pkg, text });
            count++;
          }
        } catch {
          // ignore
        }
      }
      if (count > 0) pkgSheetsSummary.push({ pkg, sheets: count });

      if (isUiPkg) {
        for (const sym of extractPrimitiveRefs(source)) {
          usageCount.set(sym, (usageCount.get(sym) ?? 0) + 1);
          if (!providedPrimitivesSet.has(sym)) {
            let list = missingMap.get(sym);
            if (!list) { list = []; missingMap.set(sym, list); }
            list.push(pkg);
          }
        }
      }
    }

    const themeSheets = [];
    for (const themePkg of [
      'dsh/node_modules/@deepseek-ai/dsh-client-ui-theme/lib/client.js',
      'dsh/node_modules/@deepseek-ai/dsh-client-ui-primitives/lib/client.js',
    ]) {
      if (!archive.entry(themePkg)) continue;
      try {
        let published;
        new Script(archive.readText(themePkg), { filename: themePkg }).runInNewContext({
          window: { __ModuleLoader__: { load(bundle) { published = bundle; } } },
        });
        for (const sheet of Object.values(published?.meta?.()?.stylesheets ?? {})) {
          const text = sheet.text({ asset: id => 'dshr-asset:' + encodeURIComponent(id) });
          if (text) themeSheets.push(text);
        }
      } catch {
        // ignore
      }
    }

    const css = createStyleEngine(
      themeSheets,
      () => ({ dark: false, viewportWidth: 1280, viewportHeight: 800, fontSize: 14, reducedMotion: false }),
      { audit: true },
    );
    for (const { text } of allSheets) css.addSheet(text);
    const cssReport = css.getAuditReport();
    const gridTrackAudit = auditGridTracksInSheets(allSheets);

    return {
      uiBundleCount: allBundles.length,
      clientPkgCount: clientPkgs.length,
      parseErrors,
      stylesheetCount: allSheets.length,
      stylesheetCountByPkg: pkgSheetsSummary,
      uniquePrimitivesUsed: usageCount.size,
      missingPrimitives: [...missingMap.entries()]
        .map(([symbol, pkgs]) => ({ symbol, count: pkgs.length, pkgs: pkgs.sort() }))
        .sort((a, b) => b.count - a.count || a.symbol.localeCompare(b.symbol)),
      css: cssReport,
      droppedLayoutProps: cssReport.droppedProperties.filter(p => p.category === 'layout').length,
      unparsedLayoutValues: cssReport.unparsedValues.filter(p => p.category === 'layout').length,
      gridTrackAudit,
    };
  });
}

const NON_HASHED_PREFIXES = new Set([
  'cordis',
  'react',
  'dshr',
  'module',
  'object',
  'window',
  'global',
  'system',
  'native',
  'client',
  'server',
  'socket',
  'cursor',
  'anchor',
  'button',
  'dialog',
  'stream',
  'string',
  'number',
  'scroll',
  'border',
  'margin',
  'shadow',
  'status',
  'toggle',
  'select',
  'option',
  'filter',
  'layout',
  'search',
  'submit',
  'cancel',
  'header',
  'footer',
  'action',
  'target',
  'source',
  'offset',
  'height',
  'inline',
  'hidden',
  'active',
  'static',
  'shared',
  'custom',
  'plugin',
  'editor',
  'reader',
  'writer',
  'loader',
  'parser',
  'mapper',
  'worker',
  'vendor',
  'assets',
  'config',
  'events',
  'styles',
  'themes',
]);

export function scanCompatOverrideLines(file, lines) {
  const hashedOverrides = [];
  const hashedPrefixOverrides = [];
  const dshAdapts = [];
  const nullFallbacks = [];
  const adaptRe = /DSH-ADAPT\[([^\]]+)\]\s*(.*)/;
  const nullFallbackRe = /\?\?\s*\(\(\)\s*=>\s*null\)/;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const adapt = adaptRe.exec(line);
    if (adapt) dshAdapts.push({ file, line: i + 1, tag: adapt[1], note: adapt[2].trim() });
    if (line.trimStart().startsWith('//')) continue;
    if (nullFallbackRe.test(line)) nullFallbacks.push({ file, line: i + 1, text: line.trim() });
    const seen = new Set();
    const hasClassContext = /\b(?:className|classes)\b/.test(line);
    for (const re of [
      /['"`](-?[A-Za-z0-9]{5,7}_[a-z][A-Za-z0-9]*)['"`]/g,
      /(?<![A-Za-z0-9_])([A-Za-z0-9]{6}_[a-z][A-Za-z0-9]*)\s*:/g,
    ]) {
      for (const m of line.matchAll(re)) {
        const sel = m[1];
        const parts = sel.split('_');
        const prefix = parts[0].replace(/^-/, '');
        const suffix = parts.slice(1).join('_');
        if (seen.has(sel)) continue;
        const hasUpperOrDigit = /[A-Z0-9]/.test(prefix);
        const isLowercaseCssHash = /^[a-z]{6}$/.test(prefix) &&
          !NON_HASHED_PREFIXES.has(prefix) &&
          (/[A-Z]/.test(suffix) || hasClassContext);
        if (!hasUpperOrDigit && !isLowercaseCssHash) continue;
        if (/^[a-z]+$/.test(prefix) && !isLowercaseCssHash) continue;
        seen.add(sel);
        hashedOverrides.push({ file, line: i + 1, selector: sel });
      }
    }
    const seenPrefix = new Set();
    for (const m of line.matchAll(/['"`]([A-Za-z0-9]{5,7}_)['"`]/g)) {
      const prefix = m[1];
      if (seenPrefix.has(prefix) || !/[A-Z0-9]/.test(prefix)) continue;
      seenPrefix.add(prefix);
      hashedPrefixOverrides.push({ file, line: i + 1, selector: prefix });
    }
  }
  return { hashedOverrides, hashedPrefixOverrides, dshAdapts, nullFallbacks };
}

export function scanCompatOverrides(compatDir = COMPAT_DIR) {
  const files = readdirSync(compatDir).filter(f => f.endsWith('.mjs') && !f.endsWith('.test.mjs')).sort();
  const hashedOverrides = [];
  const hashedPrefixOverrides = [];
  const dshAdapts = [];
  const nullFallbacks = [];

  for (const file of files) {
    const lines = readFileSync(join(compatDir, file), 'utf8').split(/\r?\n/);
    const res = scanCompatOverrideLines(file, lines);
    hashedOverrides.push(...res.hashedOverrides);
    hashedPrefixOverrides.push(...res.hashedPrefixOverrides);
    dshAdapts.push(...res.dshAdapts);
    nullFallbacks.push(...res.nullFallbacks);
  }
  return {
    hashedLiteralCount: hashedOverrides.length,
    hashedPrefixCount: hashedPrefixOverrides.length,
    hashedOverrideCount: hashedOverrides.length + hashedPrefixOverrides.length,
    hashedOverrides,
    hashedPrefixOverrides,
    dshAdaptCount: dshAdapts.length,
    dshAdapts,
    nullFallbackCount: nullFallbacks.length,
    nullFallbacks,
  };
}

function scanSandboxBbox(dir) {
  if (!existsSync(dir)) return { found: false, dir };
  const files = readdirSync(dir).filter(f => /^native-.*-bounds\.json$/.test(f)).sort();
  const byKind = new Map();
  const cases = [];
  for (const file of files) {
    const caseName = file.replace(/^native-/, '').replace(/-bounds\.json$/, '');
    const raw = JSON.parse(readFileSync(join(dir, file), 'utf8'));
    const audit = auditSingleSnapshot(raw);
    const kindCounts = {};
    for (const v of audit.violations) {
      kindCounts[v.kind] = (kindCounts[v.kind] ?? 0) + 1;
      let bucket = byKind.get(v.kind);
      if (!bucket) { bucket = { kind: v.kind, count: 0, samples: [] }; byKind.set(v.kind, bucket); }
      bucket.count++;
      if (bucket.samples.length < 8) {
        bucket.samples.push({ case: caseName, key: v.key, otherKey: v.otherKey, message: v.message });
      }
    }
    cases.push({ case: caseName, boxCount: audit.boxCount, visibleCount: audit.visibleCount, violationCount: audit.violations.length, kindCounts });
  }
  return {
    found: true,
    dir,
    caseCount: cases.length,
    byKind: [...byKind.values()].sort((a, b) => b.count - a.count),
    cases,
  };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const parityDir = process.argv[2] ? resolve(process.argv[2]) : DEFAULT_PARITY_DIR;
  const archivePath = resolveArchivePath();
  const runtime = await runRuntimeWorkspaceAudit(archivePath);
  const providedPrimitivesSet = new Set(runtime.providedPrimitives);
  const staticAudit = runStaticArchiveAudit(archivePath, providedPrimitivesSet);
  const compatOverrides = scanCompatOverrides();
  const sandboxBbox = scanSandboxBbox(parityDir);

  const summary = {
    archivePath,
    staticAudit: {
      uiBundleCount: staticAudit.uiBundleCount,
      parseErrors: staticAudit.parseErrors,
      stylesheetCount: staticAudit.stylesheetCount,
      uniquePrimitivesUsed: staticAudit.uniquePrimitivesUsed,
      providedPrimitiveCount: providedPrimitivesSet.size,
      missingPrimitiveCount: staticAudit.missingPrimitives.length,
      missingPrimitives: staticAudit.missingPrimitives,
      droppedLayoutProps: staticAudit.droppedLayoutProps,
      unparsedLayoutValues: staticAudit.unparsedLayoutValues,
      gridTrackAudit: staticAudit.gridTrackAudit,
      css: staticAudit.css,
    },
    runtimeAudit: {
      runtimeError: runtime.runtimeError,
      loadedPackages: runtime.report?.loadedPackages ?? [],
      missingPrimitives: runtime.report?.missingPrimitives ?? [],
      stubPrimitives: runtime.report?.stubPrimitives ?? [],
      missingDomApis: runtime.report?.missingDomApis ?? [],
      missingWindowApis: runtime.report?.missingWindowApis ?? [],
      cssSummary: runtime.report?.css ? {
        sheetsScanned: runtime.report.css.sheetsScanned,
        staticRulesScanned: runtime.report.css.staticRulesScanned,
        skippedSelectors: runtime.report.css.skippedSelectors.length,
        droppedProperties: runtime.report.css.droppedProperties.length,
        unparsedValues: runtime.report.css.unparsedValues.length,
        unresolvedVars: runtime.report.css.unresolvedVars.length,
      } : null,
    },
    compatOverrides,
    sandboxBbox,
  };

  console.log(JSON.stringify(summary, null, 2));
}
