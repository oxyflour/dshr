import { createRequire } from 'node:module';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, posix, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inspectDesktopArchive, readLockedDesktopRelease } from '../../../tools/dsh/desktop-asar.mjs';

const source = dirname(fileURLToPath(import.meta.url));
const install = resolve(source, '../../../target/gpuix-approval-probe');
const modules = resolve(install, 'node_modules');
const require = createRequire(resolve(install, 'package.json'));
const { build } = require('esbuild');
const licenses = ['@gpuix/react', 'react', 'react-reconciler']
  .map(name => name + '\n' + readFileSync(resolve(modules, name, 'LICENSE'), 'utf8'))
  .join('\n');

function desktopArchive() {
  const desktop = process.env.DSHR_DESKTOP_DSH || resolve(process.env.LOCALAPPDATA ?? '',
    'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe');
  return resolve(dirname(desktop), 'resources/app.asar');
}

// Index packed assets at build time. Each read is checked again in Rust.
// No upstream Client source or general filesystem access enters the bundle.
function embeddedIndex(bundle) {
  const path = desktopArchive();
  const bytes = readFileSync(path);
  const inventory = JSON.parse(readFileSync(resolve(source, '../../../docs/progress/evidence/m1.1/desktop-inventory.json')));
  const sha256 = data => createHash('sha256').update(data).digest('hex');
  if (sha256(bytes) !== inventory.archiveSha256) throw new Error('Unexpected Desktop archive');
  const base = 8 + bytes.readUInt32LE(4);
  return inspectDesktopArchive(path, archive => {
    readLockedDesktopRelease(archive);
    const files = Object.create(null);
    function add(name) {
      if (files[name]) return;
      const entry = archive.entry(name);
      if (!entry || entry.unpacked) throw new Error('Missing packed asset ' + name);
      const offset = base + Number(entry.offset);
      const data = bytes.subarray(offset, offset + entry.size);
      files[name] = { offset, size: data.length, sha256: sha256(data) };
      if (name.endsWith('.cjs') || name.startsWith('dsh/node_modules/diff/')) {
        for (const [, key] of data.toString().matchAll(/require\("([^"]+)"\)/g)) {
          const dependency = posix.join(posix.dirname(name), key);
          if (!dependency.startsWith(name.split('/').slice(0, 3).join('/') + '/')) throw new Error('Unexpected dependency');
          add(dependency);
        }
      }
    }
    for (const name of ['package.json', 'dsh/desktop-runtime.json', 'dsh/node_modules/@deepseek-ai/dsh/package.json',
      'dsh/node_modules/zod/index.cjs', 'dsh/node_modules/diff/libcjs/index.js']) add(name);
    for (const name of ['theme/src/styles/base.css', 'theme/src/styles/design-platform.css',
      'chat/lib/assets/running-whale@2x-06738fa29b2f.png', 'brand-official/lib/assets/breach-atlas-43c5305a3d4d.webp']) {
      add('dsh/node_modules/@deepseek-ai/dsh-client-ui-' + name);
    }
    // Inert profile declarations for native menus. Never import the application.
    for (const bundle of ['base', 'web-app']) {
      const root = 'dsh/node_modules/@deepseek-ai/dsh-' + bundle;
      add(root + '/package.json');
      add(root + '/cordis.patch.yml');
    }
    for (const name of ['standard', 'ptc', 'minimal', 'cordis']) {
      add('dsh/node_modules/@deepseek-ai/dsh-web-app/presets/' + name + '.patch.yml');
    }
    const assets = 'dsh/node_modules/@deepseek-ai/dsh-web-frontend/dist/assets/';
    add(assets + 'index-Ciz7DZxv.js');
    add(assets + 'vendor-BUMdD3V7.js');
    for (const file of archive.list(assets + 'langs')) add(assets + 'langs/' + file);
    const scope = 'dsh/node_modules/@deepseek-ai';
    add(scope + '/dsh-client-ui-sidebar-documentpreview/lib/client.excel.js');
    // Include only Client entries explicitly pinned by a digest in the embedded build.
    for (const pkg of archive.list(scope)) {
      const path = scope + '/' + pkg + '/lib/client.js';
      if (archive.entry(path) && bundle.includes(sha256(archive.readBytes(path)))) add(path);
    }
    return { size: bytes.length, files };
  });
}

function lockedDesktopEntry(packageName, entry, digest) {
  return inspectDesktopArchive(desktopArchive(), app => {
    const root = 'dsh/node_modules/@deepseek-ai/' + packageName + '/';
    const code = app.readText(root + entry);
    if (createHash('sha256').update(code).digest('hex') !== digest) {
      throw new Error('Unexpected locked Desktop entry: ' + root + entry);
    }
    return '/*!\n' + app.readText(root + 'LICENSE') + '\n*/\n' + code;
  });
}

const reconcilerOnly = {
  name: 'reconciler-only',
  setup(build) {
    build.onResolve({ filter: /^@gpuix\/react$/ }, () => ({ path: 'reconciler', namespace: 'dshr-gpuix' }));
    build.onLoad({ filter: /.*/, namespace: 'dshr-gpuix' }, () => ({
      contents: "export { createRoot, flushSync } from './reconciler.js';",
      resolveDir: resolve(modules, '@gpuix/react/dist/reconciler'),
    }));
  },
};

const lockedTimer = {
  name: 'locked-cordis-timer',
  setup(builder) {
    builder.onResolve({ filter: /^@deepseek-ai\/cordis$/ }, () => ({ path: resolve(source, 'react-cordis-context.mjs') }));
    builder.onResolve({ filter: /^@deepseek-ai\/cordis-plugin-timer$/ }, () => ({ path: 'timer', namespace: 'dshr-cordis' }));
    builder.onLoad({ filter: /^timer$/, namespace: 'dshr-cordis' }, () => ({
      contents: lockedDesktopEntry('cordis-plugin-timer', 'lib/index.js',
        'cf37f285b6ca581d30668e6dd55a465b3c29573a1b1377b9e37f759cc51c1820'),
    }));
  },
};

const lockedShortcuts = {
  name: 'locked-shortcut-protocol',
  setup(builder) {
    const namespace = 'dshr-shortcuts';
    builder.onResolve({ filter: /^dshr:shortcut-protocol$/ }, () => ({ path: 'protocol', namespace }));
    builder.onResolve({ filter: /^@deepseek-ai\/dsh-util-crypto$/, namespace }, () => builder.initialOptions.platform === 'browser'
      ? { path: resolve(source, 'react-embedded-assets.mjs') } : { path: 'node:crypto', external: true });
    builder.onResolve({ filter: /^@deepseek-ai\/dsh-util-values$/, namespace }, () => ({ path: 'values', namespace }));
    builder.onLoad({ filter: /^protocol$/, namespace }, () => ({
      contents: lockedDesktopEntry('dsh-client-shortcuts', 'lib/protocol.js',
        '26983cd4712277d2b79d33f1ad0f2d078920079030298e4a8f2b7d63b6148ef3'),
    }));
    builder.onLoad({ filter: /^values$/, namespace }, () => ({
      contents: 'export function assertNever(value) { throw new TypeError("Unexpected shortcut operation: " + value); }',
    }));
  },
};

// Use exactly the desktop business bindings with the release's browser React.
// The original frontend has already loaded its dependencies from the archive.
export async function browserComparisonBindings() {
  const result = await build({
    entryPoints: [resolve(source, 'react-host-browser.fixture.mjs')],
    bundle: true, platform: 'browser', format: 'iife', target: 'es2024', write: false,
    plugins: [{ name: 'stock-client-context', setup(builder) {
      builder.onResolve({ filter: /^react$/ }, () => ({ path: 'react', namespace: 'stock' }));
      builder.onLoad({ filter: /.*/, namespace: 'stock' }, () => ({ contents: 'module.exports = globalThis.modules.react' }));
      builder.onResolve({ filter: /^\.\/react-host\.mjs$/ }, () => ({ path: resolve(source, 'react-state.mjs') }));
      builder.onResolve({ filter: /^\.\/react-desktop-dependency\.mjs$/ }, () => ({ path: 'dependency', namespace: 'desktop' }));
      builder.onLoad({ filter: /.*/, namespace: 'desktop' }, () => ({
        contents: 'export const requireDesktopDependency = (_, key) => globalThis.modules[key]',
      }));
    } }],
  });
  return result.outputFiles[0].text;
}

export async function bundleHostedClient(entry, outfile) {
  const embedded = entry === 'react-embedded.mjs';
  const { metafile } = await build({
    entryPoints: [resolve(source, entry)],
    outfile,
    bundle: true,
    platform: embedded ? 'browser' : 'node',
    format: embedded ? 'iife' : 'cjs',
    target: embedded ? 'es2023' : 'node24',
    minify: true,
    legalComments: 'eof',
    logOverride: { 'empty-import-meta': 'silent' },
    define: { 'process.env.NODE_ENV': '"production"' },
    nodePaths: [modules],
    metafile: true,
    banner: {
      js: '// Generated from ' + entry + '. Locked React 19.2.0, GPUIX 0.11.0.\n'
        + '/*\n' + licenses + '\n*/',
    },
    plugins: [reconcilerOnly, lockedShortcuts, {
      name: 'embedded-platform',
      setup(builder) {
        if (!embedded) return;
        builder.onResolve({ filter: /^node:timers\/promises$/ }, () => ({ path: resolve(source, 'react-embedded-globals.mjs') }));
        builder.onResolve({ filter: /^\.\/react-cordis-compartment\.mjs$/ }, () => ({
          path: resolve(source, 'react-embedded-cordis.mjs'),
        }));
        builder.onResolve({ filter: /^(node:vm|node:crypto|\.\/react-(assets|desktop-dependency)\.mjs)$/ }, () => ({
          path: resolve(source, 'react-embedded-assets.mjs'),
        }));
      },
    }, {
      name: 'cordis-realm',
      setup(builder) {
        builder.onResolve({ filter: /^dshr:cordis-realm$/ }, () => ({ path: 'realm', namespace: 'dshr-cordis' }));
        builder.onLoad({ filter: /.*/, namespace: 'dshr-cordis' }, async () => {
          const result = await build({ entryPoints: [resolve(source, 'react-cordis-realm.mjs')],
            bundle: true, platform: 'browser', format: 'iife', target: 'es2024', minify: true, write: false,
            define: { 'process.env.NODE_ENV': '"production"' }, nodePaths: [modules], plugins: [reconcilerOnly, lockedTimer] });
          return { contents: result.outputFiles[0].text, loader: 'text' };
        });
      },
    }],
  });
  if (Object.keys(metafile.inputs).some(path => /native-win32|gpuix\/native\/index\./.test(path))) {
    throw new Error('Hosted React runtime includes the GPUIX native window bindings');
  }
  // D-07: only the legacy stdio entry and the separate parity fixture read stdin.
  for (const [path, input] of Object.entries(metafile.inputs)) {
    const stdioEntry = resolve(path) === resolve(source, entry)
      && (entry === 'react-worker.mjs' || entry === 'react-host-neighbors.fixture.mjs');
    for (const dependency of input.imports) {
      const name = dependency.path.replace(/^node:/, '');
      if (name === 'child_process' || name === 'cluster' || name === 'worker_threads'
          || (name.startsWith('readline') && !stdioEntry)) {
        throw new Error('D-07: unexpected runtime dependency ' + name + ' in ' + path);
      }
    }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const embedded = resolve(source, 'react-embedded.bundle.js');
  await bundleHostedClient('react-worker.mjs', resolve(source, 'react-approval.bundle.cjs'));
  await bundleHostedClient('react-embedded.mjs', embedded);
  const index = embeddedIndex(readFileSync(embedded, 'utf8'));
  writeFileSync(resolve(source, 'react-embedded-index.json'), JSON.stringify(index, null, 2) + '\n');
}
