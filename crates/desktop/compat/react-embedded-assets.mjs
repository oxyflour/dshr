// The Rust loader exposes only verified files from the locked release.
// Only trusted built-ins run here. This is not a sandbox for third-party code.
export const platform = 'win32';
export const inspectDesktopArchive = (archive, visit) => visit(archive);
export const verifyRelease = archive => {
  if (archive !== lockedArchive) throw new Error('Unexpected Desktop archive');
};
export const lockedArchive = { readText: (path, digest = '') => dshrRead(path, digest) };
export const verified = (archive, name, digest) => archive.readText(name, digest);

export function runInNewContext(source, bindings = {}) {
  const names = Object.keys(bindings);
  return Function(...names, 'return eval(' + JSON.stringify(source) + ')')(...Object.values(bindings));
}

export function requireDesktopDependency(archive, name) {
  verifyRelease(archive);
  if (name !== 'zod') throw new Error('Unsupported embedded dependency: ' + name);
  const cache = new Map();
  function load(path) {
    if (cache.has(path)) return cache.get(path).exports;
    const source = archive.readText('dsh/node_modules/zod/' + path);
    const module = { exports: {} };
    cache.set(path, module);
    function localRequire(key) {
      if (!key.startsWith('.')) throw new Error('Expected a relative Zod import');
      const parts = path.split('/').slice(0, -1);
      for (const part of key.split('/')) {
        if (part === '..') {
          if (!parts.length) throw new Error('Unexpected Zod import');
          parts.pop();
        } else if (part !== '.') parts.push(part);
      }
      return load(parts.join('/'));
    }
    Function('exports', 'require', 'module', source)(module.exports, localRequire, module);
    return module.exports;
  }
  return load('index.cjs');
}
