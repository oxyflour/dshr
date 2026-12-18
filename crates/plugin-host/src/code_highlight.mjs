import { createHash } from 'node:crypto';
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const desktop = JSON.parse(await readFile(join(process.argv[1], '../package.json'), 'utf8'));
const release = desktop.version;
if (release !== '0.3.0-rc.1' || desktop.dshBuildCommit !== '644b8bfaad077cfdef8e12e9a99185faddc444bc') {
  throw Error('The syntax comparison requires a locked Desktop release');
}
const byteLength = text => Buffer.byteLength(text);

async function openHighlighter() {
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

await serveExecutor(async (operation, args) => {
  if (operation === 'hello') return { dsh: release, cordis: '4.2.0' };
  return project(operation, args);
}, () => {});
