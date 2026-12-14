import { createHash } from 'node:crypto';
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const desktop = JSON.parse(await readFile(join(process.argv[1], '../package.json'), 'utf8'));
const release = desktop.version;
const registry = release === '0.3.0-rc.1';
if (registry ? desktop.dshBuildCommit !== '644b8bfaad077cfdef8e12e9a99185faddc444bc'
  : release !== '0.2.2-rc.5' || desktop.dshBuildCommit !== '3f85d888b1297107937d9bd5b853f7e733e179a4') {
  throw Error('The syntax comparison requires a locked Desktop release');
}
const assets = join(process.argv[1], 'node_modules/@deepseek-ai/dsh-web-frontend/dist/assets');
const entryName = 'index-Ciz7DZxv.js';
const vendorName = 'vendor-BUMdD3V7.js';
const byteLength = text => Buffer.byteLength(text);

async function openHighlighter() {
  if (registry) {
    // Independent Node comparison fixture. Check the complete primitive chunk set before evaluation.
    const dir = join(process.argv[1], 'node_modules/@deepseek-ai/dsh-client-ui-primitives/lib');
    const files = new Map();
    const hash = createHash('sha256');
    for (const name of (await readdir(dir)).filter(name => /^client(?:\.[a-z-]+)?\.js$/.test(name)).sort()) {
      const bytes = await readFile(join(dir, name));
      hash.update(name + ':' + bytes.length + ':').update(bytes);
      files.set(name, bytes.toString('utf8'));
    }
    if (hash.digest('hex') !== '1cd3888f7b4a9113de1f91c3132d2bff3b4f8c2c76ca61c2b85f395a4823430a') {
      throw Error('Unexpected Desktop syntax chunks');
    }
    return primitiveSyntax(name => files.get(name));
  }
  const [entry, vendor] = await Promise.all([
    readFile(join(assets, entryName), 'utf8'),
    readFile(join(assets, vendorName)),
  ]);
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
  if (operation === 'hello') return { dsh: release, cordis: registry ? '4.2.0' : '4.1.0' };
  return project(operation, args);
}, () => {});
