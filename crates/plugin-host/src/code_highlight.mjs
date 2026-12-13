import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const release = '0.2.2-rc.5';
const assets = join(process.argv[1], 'node_modules/@deepseek-ai/dsh-web-frontend/dist/assets');
const entryName = 'index-Ciz7DZxv.js';
const vendorName = 'vendor-BUMdD3V7.js';
const byteLength = text => Buffer.byteLength(text);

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
  const module = syntaxSource(entry, JSON.stringify(pathToFileURL(join(assets, vendorName)).href),
    path => `import(${JSON.stringify(pathToFileURL(join(assets, path)).href)})`);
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

await serveExecutor(async (operation, args) => {
  if (operation === 'hello') return { dsh: release, cordis: '4.1.0' };
  return project(operation, args);
}, () => {});
