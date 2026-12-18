// The Rust loader exposes only verified files from the locked release.
// Only trusted built-ins run here. This is not a sandbox for third-party code.
export const platform = 'win32';
export const inspectDesktopArchive = (archive, visit) => visit(archive);
export const verifyRelease = archive => {
  if (archive !== lockedArchive) throw new Error('Unexpected Desktop archive');
};
export const lockedArchive = {
  readText: (path, digest = '') => dshrRead(path, digest),
  readBytes: path => ({ toString: encoding => {
    if (encoding !== 'base64') throw new Error('Expected base64');
    return dshrAsset(path, '');
  } }),
};
export const verifiedBase64 = (archive, name, digest) => {
  verifyRelease(archive);
  return dshrAsset(name, digest);
};
export async function readShortcuts(document) {
  if (document?.failed) throw new Error('Unreadable shortcut document');
  return document?.raw ?? null;
}
export const randomUUID = () => crypto.randomUUID();
export const verified = (archive, name, digest) => archive.readText(name, digest);

export function runInNewContext(source, bindings = {}) {
  const names = Object.keys(bindings);
  // Stock modules use both lexical imports and globalThis.dshDesktop.
  const globals = Object.create(globalThis, Object.getOwnPropertyDescriptors(bindings));
  return Function(...names, 'globalThis', '__dshrSource', 'return eval(__dshrSource)')
    .call(globals, ...Object.values(bindings), globals, source);
}

const dependencies = new Map();
export function requireDesktopDependency(archive, name) {
  verifyRelease(archive);
  if (name !== 'zod' && name !== 'diff') throw new Error('Unsupported embedded dependency: ' + name);
  if (dependencies.has(name)) return dependencies.get(name);
  const cache = new Map();
  function load(path) {
    if (cache.has(path)) return cache.get(path).exports;
    const source = archive.readText('dsh/node_modules/' + name + '/' + path);
    const module = { exports: {} };
    cache.set(path, module);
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
    Function('exports', 'require', 'module', source)(module.exports, localRequire, module);
    return module.exports;
  }
  const dependency = load(name === 'zod' ? 'index.cjs' : 'libcjs/index.js');
  dependencies.set(name, dependency);
  return dependency;
}
