import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const source = dirname(fileURLToPath(import.meta.url));
const install = resolve(source, '../../../target/gpuix-approval-probe');
const modules = resolve(install, 'node_modules');
const require = createRequire(resolve(install, 'package.json'));
const { build } = require('esbuild');
const licenses = ['@gpuix/react', 'react', 'react-reconciler']
  .map(name => name + '\n' + readFileSync(resolve(modules, name, 'LICENSE'), 'utf8'))
  .join('\n');
const { metafile } = await build({
  entryPoints: [resolve(source, 'react-approval.mjs')],
  outfile: resolve(source, 'react-approval.bundle.cjs'),
  bundle: true,
  platform: 'node',
  format: 'cjs',
  target: 'node24',
  minify: true,
  legalComments: 'eof',
  logOverride: { 'empty-import-meta': 'silent' },
  define: { 'process.env.NODE_ENV': '"production"' },
  nodePaths: [modules],
  metafile: true,
  banner: {
    js: '// Generated from react-approval.mjs. Locked React 19.2.0, GPUIX 0.11.0.\n'
      + '/*\n' + licenses + '\n*/',
  },
  plugins: [{
    name: 'reconciler-only',
    setup(build) {
      build.onResolve({ filter: /^@gpuix\/react$/ }, () => ({
        path: 'reconciler', namespace: 'dshr-gpuix',
      }));
      build.onLoad({ filter: /.*/, namespace: 'dshr-gpuix' }, () => ({
        contents: [
          "export { createRoot, flushSync } from './reconciler.js';",
          "export { handleGpuixEvent } from './event-registry.js';",
        ].join('\n'),
        resolveDir: resolve(modules, '@gpuix/react/dist/reconciler'),
      }));
    },
  }],
});
if (Object.keys(metafile.inputs).some(path => /native-win32|gpuix\/native\/index\./.test(path))) {
  throw new Error('Approval runtime includes the GPUIX native window bindings');
}
