import { randomUUID } from 'node:crypto';
import { runInNewContext } from 'node:vm';

export { randomUUID, runInNewContext };
export const platform = 'win32';
export const inspectDesktopArchive = (archive, visit) => visit(archive);
export const verifyRelease = archive => {
  if (archive !== lockedArchive) throw new Error('Unexpected Desktop archive');
};
export const lockedArchive = {
  readText: (path, digest = '') => __dshrNativeRead(path, digest),
  readBytes: path => Buffer.from(__dshrNativeAsset(path, ''), 'base64'),
};
export const verifiedBase64 = (archive, name, digest) => {
  verifyRelease(archive);
  return __dshrNativeAsset(name, digest);
};
export async function readShortcuts(document) {
  if (document?.failed) throw new Error('Unreadable shortcut document');
  return document?.raw ?? null;
}
export const verified = (archive, name, digest) => archive.readText(name, digest);

const dependencies = new Map();
export function requireDesktopDependency(archive, name) {
  verifyRelease(archive);
  if (name !== 'zod' && name !== 'diff') throw new Error('Unsupported embedded dependency: ' + name);
  if (dependencies.has(name)) return dependencies.get(name);
  const cache = new Map();
  function load(path) {
    if (cache.has(path)) return cache.get(path).exports;
    const source = archive.readText('dsh/node_modules/' + name + '/' + path);
    const mod = { exports: {} };
    cache.set(path, mod);
    function localRequire(key) {
      if (!key.startsWith('.')) throw new Error('Expected a relative CommonJS import');
      const parts = path.split('/').slice(0, -1);
      for (const part of key.split('/')) {
        if (part === '..') {
          if (!parts.length) throw new Error('Unexpected CommonJS import');
          parts.pop();
        } else if (part !== '.') parts.push(part);
      }
      return load(parts.join('/'));
    }
    Function('exports', 'require', 'module', source)(mod.exports, localRequire, mod);
    return mod.exports;
  }
  const dependency = load(name === 'zod' ? 'index.cjs' : 'libcjs/index.js');
  dependencies.set(name, dependency);
  return dependency;
}
