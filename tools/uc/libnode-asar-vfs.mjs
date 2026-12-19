// Minimal read-only ASAR VFS preload for Node 24 (spike for embedded libnode).
// Uses Node 24's synchronous module.registerHooks + minimal read-only node:fs patch.
import fs from 'node:fs';
import module from 'node:module';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const asarPath = path.resolve(
  process.env.DSHR_ASAR_PATH
    ?? 'C:/Projects/dshr-codex/target/debug/dsh-0.3.0-rc.1/resources/app.asar',
);
const unpackedRoot = asarPath + '.unpacked';
const norm = p => path.resolve(String(p)).replaceAll('\\', '/');
const asarNorm = norm(asarPath);
const asarNormLower = asarNorm.toLowerCase();

// Parse ASAR Pickle header once.
const asarFd = fs.openSync(asarPath, 'r');
const hdrPrefix = Buffer.alloc(8);
fs.readSync(asarFd, hdrPrefix, 0, 8, 0);
const hdrSize = hdrPrefix.readUInt32LE(4);
const hdrBuf = Buffer.alloc(hdrSize);
fs.readSync(asarFd, hdrBuf, 0, hdrSize, 8);
const jsonSize = hdrBuf.readUInt32LE(4);
const tree = JSON.parse(hdrBuf.toString('utf8', 8, 8 + jsonSize));
const contentOffset = 8 + hdrSize;

function splitAsar(input) {
  if (input === null || input === undefined) return null;
  let str;
  if (input instanceof URL) str = fileURLToPath(input);
  else if (Buffer.isBuffer(input)) str = input.toString('utf8');
  else if (typeof input === 'string') str = input;
  else return null;
  if (!str.toLowerCase().includes('.asar')) return null;
  const full = norm(str);
  const fullLower = full.toLowerCase();
  if (fullLower === asarNormLower) return { rel: '' };
  if (!fullLower.startsWith(asarNormLower + '/')) return null;
  return { rel: full.slice(asarNorm.length + 1) };
}

function lookup(rel) {
  if (!rel) return tree;
  let cur = tree;
  for (const part of rel.split('/')) {
    if (!part || part === '.') continue;
    if (!cur?.files || !Object.hasOwn(cur.files, part)) return undefined;
    cur = cur.files[part];
  }
  return cur;
}

const orig = {
  existsSync: fs.existsSync,
  readFileSync: fs.readFileSync,
  statSync: fs.statSync,
  lstatSync: fs.lstatSync,
  realpathSync: fs.realpathSync,
  readdirSync: fs.readdirSync,
  accessSync: fs.accessSync,
  promisesReadFile: fs.promises.readFile,
  promisesStat: fs.promises.stat,
  promisesAccess: fs.promises.access,
  promisesReaddir: fs.promises.readdir,
  promisesRealpath: fs.promises.realpath,
};

function makeStat(entry, options) {
  const isDir = Boolean(entry.files);
  const size = isDir ? 0 : (entry.size ?? 0);
  const mtime = new Date(0);
  if (options?.bigint) {
    return {
      dev: 0n, ino: 0n, mode: isDir ? 0o040555n : 0o100444n, nlink: 1n, uid: 0n, gid: 0n, rdev: 0n,
      size: BigInt(size), blksize: 4096n, blocks: BigInt(Math.ceil(size / 512)),
      atimeMs: 0n, mtimeMs: 0n, ctimeMs: 0n, birthtimeMs: 0n,
      atimeNs: 0n, mtimeNs: 0n, ctimeNs: 0n, birthtimeNs: 0n,
      atime: mtime, mtime, ctime: mtime, birthtime: mtime,
      isFile: () => !isDir,
      isDirectory: () => isDir,
      isBlockDevice: () => false,
      isCharacterDevice: () => false,
      isSymbolicLink: () => false,
      isFIFO: () => false,
      isSocket: () => false,
    };
  }
  return {
    dev: 0, ino: 0, mode: isDir ? 0o040555 : 0o100444, nlink: 1, uid: 0, gid: 0, rdev: 0,
    size, blksize: 4096, blocks: Math.ceil(size / 512),
    atimeMs: 0, mtimeMs: 0, ctimeMs: 0, birthtimeMs: 0,
    atime: mtime, mtime, ctime: mtime, birthtime: mtime,
    isFile: () => !isDir,
    isDirectory: () => isDir,
    isBlockDevice: () => false,
    isCharacterDevice: () => false,
    isSymbolicLink: () => false,
    isFIFO: () => false,
    isSocket: () => false,
  };
}

function readAsarEntry(rel, entry, options) {
  const encoding = typeof options === 'string' ? options : options?.encoding;
  if (entry.unpacked) {
    const target = path.join(unpackedRoot, ...rel.split('/'));
    return orig.readFileSync(target, options);
  }
  const buf = Buffer.alloc(entry.size);
  const read = fs.readSync(asarFd, buf, 0, entry.size, contentOffset + Number(entry.offset));
  if (read !== entry.size) throw new Error(`Truncated ASAR read: ${rel}`);
  return encoding ? buf.toString(encoding) : buf;
}

function enoent(p) {
  const err = new Error(`ENOENT: no such file or directory, '${p}'`);
  err.code = 'ENOENT';
  return err;
}

fs.existsSync = p => {
  const hit = splitAsar(p);
  if (!hit) return orig.existsSync(p);
  return lookup(hit.rel) !== undefined;
};

fs.readFileSync = (p, options) => {
  const hit = splitAsar(p);
  if (!hit) return orig.readFileSync(p, options);
  const entry = lookup(hit.rel);
  if (!entry || entry.files) throw enoent(p);
  return readAsarEntry(hit.rel, entry, options);
};

fs.statSync = (p, options) => {
  const hit = splitAsar(p);
  if (!hit) return orig.statSync(p, options);
  const entry = lookup(hit.rel);
  if (!entry) {
    if (options?.throwIfNoEntry === false) return undefined;
    throw enoent(p);
  }
  return makeStat(entry, options);
};

fs.lstatSync = fs.statSync;

fs.realpathSync = Object.assign((p, options) => {
  const hit = splitAsar(p);
  if (!hit) return orig.realpathSync(p, options);
  if (lookup(hit.rel) === undefined) throw enoent(p);
  return hit.rel ? path.join(asarPath, ...hit.rel.split('/')) : asarPath;
}, { native: p => {
  const hit = splitAsar(p);
  if (!hit) return orig.realpathSync.native(p);
  if (lookup(hit.rel) === undefined) throw enoent(p);
  return hit.rel ? path.join(asarPath, ...hit.rel.split('/')) : asarPath;
} });

fs.readdirSync = (p, options) => {
  const hit = splitAsar(p);
  if (!hit) return orig.readdirSync(p, options);
  const entry = lookup(hit.rel);
  if (!entry || !entry.files) throw enoent(p);
  const names = Object.keys(entry.files);
  if (options?.withFileTypes) {
    return names.map(name => {
      const child = entry.files[name];
      const isDir = Boolean(child.files);
      return {
        name,
        parentPath: String(p),
        isFile: () => !isDir,
        isDirectory: () => isDir,
        isSymbolicLink: () => false,
        isBlockDevice: () => false,
        isCharacterDevice: () => false,
        isFIFO: () => false,
        isSocket: () => false,
      };
    });
  }
  return names;
};

fs.accessSync = p => {
  const hit = splitAsar(p);
  if (!hit) return orig.accessSync(p);
  if (lookup(hit.rel) === undefined) throw enoent(p);
};

fs.promises.readFile = async (p, options) => {
  const hit = splitAsar(p);
  if (!hit) return orig.promisesReadFile(p, options);
  const entry = lookup(hit.rel);
  if (!entry || entry.files) throw enoent(p);
  return readAsarEntry(hit.rel, entry, options);
};
fs.promises.stat = async (p, options) => {
  const hit = splitAsar(p);
  if (!hit) return orig.promisesStat(p, options);
  const entry = lookup(hit.rel);
  if (!entry) throw enoent(p);
  return makeStat(entry, options);
};
fs.promises.lstat = fs.promises.stat;
fs.promises.access = async (p, mode) => {
  const hit = splitAsar(p);
  if (!hit) return orig.promisesAccess(p, mode);
  if (lookup(hit.rel) === undefined) throw enoent(p);
};
fs.promises.readdir = async (p, options) => fs.readdirSync(p, options);
fs.promises.realpath = async (p, options) => fs.realpathSync(p, options);
if (typeof module.syncBuiltinESMExports === 'function') module.syncBuiltinESMExports();

function readJson(rel) {
  const entry = lookup(rel);
  if (!entry || entry.files) return undefined;
  return JSON.parse(readAsarEntry(rel, entry, 'utf8'));
}

function resolveFileOrDir(rel) {
  const clean = rel.replace(/\/+$/, '');
  const entry = lookup(clean);
  if (entry && !entry.files) return clean;
  for (const ext of ['.js', '.cjs', '.mjs', '.json']) {
    const e = lookup(clean + ext);
    if (e && !e.files) return clean + ext;
  }
  if (entry?.files) {
    const pkg = readJson(clean + '/package.json');
    if (pkg?.main) {
      const hit = resolveFileOrDir(path.posix.join(clean, pkg.main));
      if (hit) return hit;
    }
    for (const idx of ['index.js', 'index.cjs', 'index.mjs']) {
      const e = lookup(clean + '/' + idx);
      if (e && !e.files) return clean + '/' + idx;
    }
  }
  return undefined;
}

function pickExport(target, conditions) {
  if (typeof target === 'string') return target;
  if (Array.isArray(target)) {
    for (const item of target) {
      const hit = pickExport(item, conditions);
      if (hit) return hit;
    }
    return undefined;
  }
  if (target && typeof target === 'object') {
    for (const key of conditions) {
      if (Object.hasOwn(target, key)) {
        const hit = pickExport(target[key], conditions);
        if (hit) return hit;
      }
    }
    if (Object.hasOwn(target, 'default')) return pickExport(target.default, conditions);
  }
  return undefined;
}

function resolvePackageSubpath(pkgRel, subpath, isEsm) {
  const pkgDir = pkgRel;
  if (!lookup(pkgDir)?.files) return undefined;
  const pkg = readJson(pkgDir + '/package.json');
  const key = subpath ? './' + subpath : '.';
  if (pkg?.exports) {
    const conds = isEsm ? ['node', 'import', 'default'] : ['node', 'require', 'default'];
    const exportsObj = typeof pkg.exports === 'string' || !Object.keys(pkg.exports).some(k => k.startsWith('.'))
      ? { '.': pkg.exports }
      : pkg.exports;
    if (Object.hasOwn(exportsObj, key)) {
      const target = pickExport(exportsObj[key], conds);
      if (target) return resolveFileOrDir(path.posix.join(pkgDir, target));
    }
    for (const [pat, spec] of Object.entries(exportsObj)) {
      if (!pat.includes('*')) continue;
      const [pre, post] = pat.split('*');
      if (key.startsWith(pre) && key.endsWith(post)) {
        const mid = key.slice(pre.length, key.length - post.length);
        const target = pickExport(spec, conds);
        if (target) return resolveFileOrDir(path.posix.join(pkgDir, target.replaceAll('*', mid)));
      }
    }
  }
  if (subpath) return resolveFileOrDir(path.posix.join(pkgDir, subpath));
  if (pkg?.main) return resolveFileOrDir(path.posix.join(pkgDir, pkg.main));
  return resolveFileOrDir(pkgDir + '/index.js');
}

function splitPackageName(specifier) {
  if (specifier.startsWith('@')) {
    const parts = specifier.split('/');
    if (parts.length < 2) return null;
    return { pkg: parts[0] + '/' + parts[1], subpath: parts.slice(2).join('/') };
  }
  const idx = specifier.indexOf('/');
  return idx < 0 ? { pkg: specifier, subpath: '' } : { pkg: specifier.slice(0, idx), subpath: specifier.slice(idx + 1) };
}

function resolveInAsar(specifier, parentRel, isEsm) {
  if (specifier.startsWith('./') || specifier.startsWith('../')) {
    const dir = path.posix.dirname(parentRel);
    return resolveFileOrDir(path.posix.normalize(path.posix.join(dir, specifier)));
  }
  const parsed = splitPackageName(specifier);
  if (!parsed) return undefined;
  const parts = path.posix.dirname(parentRel).split('/').filter(Boolean);
  for (;;) {
    const nm = [...parts, 'node_modules', parsed.pkg].join('/');
    const hit = resolvePackageSubpath(nm, parsed.subpath, isEsm);
    if (hit) return hit;
    if (!parts.length) break;
    parts.pop();
  }
  return undefined;
}

const internalRequire = module.createRequire(import.meta.url);
const virtualRequireBuiltin = path.join(asarPath, '__dshr_require_builtin__.js');
const canRequireInternals = (() => {
  try {
    return typeof internalRequire('internal/modules/esm/loader')?.getOrInitializeCascadedLoader === 'function';
  } catch (err) {
    console.error('VFS canRequireInternals=false:', err.message);
    return false;
  }
})();
const origLoad = module._load;
module._load = function (request, parent, isMain) {
  if (request === 'node-addon-require-builtin' && canRequireInternals) {
    return { requireBuiltin: id => internalRequire(id) };
  }
  return origLoad.call(this, request, parent, isMain);
};

const origResolveFilename = module._resolveFilename;
module._resolveFilename = function (request, parent, isMain, options) {
  if (typeof request === 'string' && !module.isBuiltin(request)) {
    if (request === 'node-addon-require-builtin' && canRequireInternals) {
      return virtualRequireBuiltin;
    }
    const absHit = path.isAbsolute(request) ? splitAsar(request) : null;
    if (absHit) {
      const resolved = resolveFileOrDir(absHit.rel);
      if (resolved) return path.join(asarPath, ...resolved.split('/'));
    }
    if (Array.isArray(options?.paths)) {
      const parsed = splitPackageName(request);
      if (parsed) {
        for (const base of options.paths) {
          const baseHit = splitAsar(base);
          if (!baseHit) continue;
          const nm = path.posix.join(baseHit.rel, parsed.pkg);
          const resolved = resolvePackageSubpath(nm, parsed.subpath, false);
          if (resolved) return path.join(asarPath, ...resolved.split('/'));
        }
      }
    }
    const parentName = parent?.filename;
    const hit = parentName ? splitAsar(parentName) : null;
    if (hit) {
      const resolved = resolveInAsar(request, hit.rel, false);
      if (resolved) return path.join(asarPath, ...resolved.split('/'));
    }
  }
  return origResolveFilename.call(this, request, parent, isMain, options);
};

const origExtensions = module._extensions;
for (const [ext, handler] of Object.entries(origExtensions)) {
  if (ext !== '.js' && ext !== '.cjs' && ext !== '.json') continue;
  origExtensions[ext] = function (mod, filename) {
    if (filename === virtualRequireBuiltin) {
      mod.exports = { requireBuiltin: id => internalRequire(id) };
      return;
    }
    const hit = splitAsar(filename);
    if (!hit) return handler(mod, filename);
    const entry = lookup(hit.rel);
    if (!entry || entry.files) return handler(mod, filename);
    const source = readAsarEntry(hit.rel, entry, 'utf8');
    if (ext === '.json') mod.exports = JSON.parse(source);
    else mod._compile(source, filename);
  };
}

if (typeof module.registerHooks === 'function') {
  module.registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier.startsWith('file:')) {
        const hit = splitAsar(fileURLToPath(specifier));
        if (hit && lookup(hit.rel)) {
          return { url: pathToFileURL(path.join(asarPath, ...hit.rel.split('/'))).href, shortCircuit: true };
        }
      }
      if (context.parentURL?.startsWith('file:') && !module.isBuiltin(specifier)) {
        const parentHit = splitAsar(new URL(context.parentURL));
        if (parentHit) {
          const resolved = resolveInAsar(specifier, parentHit.rel, true);
          if (resolved) {
            return { url: pathToFileURL(path.join(asarPath, ...resolved.split('/'))).href, shortCircuit: true };
          }
        }
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (url.startsWith('file:')) {
        const filePath = fileURLToPath(url);
        const hit = splitAsar(filePath);
        if (hit) {
          const entry = lookup(hit.rel);
          if (entry && !entry.files) {
            let format = 'module';
            if (filePath.endsWith('.cjs')) format = 'commonjs';
            else if (filePath.endsWith('.json')) format = 'json';
            else if (filePath.endsWith('.js')) {
              // Walk up for nearest package.json type.
              const parts = hit.rel.split('/').slice(0, -1);
              format = 'commonjs';
              while (parts.length) {
                const pkgRel = [...parts, 'package.json'].join('/');
                const pkgEntry = lookup(pkgRel);
                if (pkgEntry && !pkgEntry.files) {
                  const pkg = JSON.parse(readAsarEntry(pkgRel, pkgEntry, 'utf8'));
                  if (pkg.type === 'module') format = 'module';
                  break;
                }
                parts.pop();
              }
            }
            const source = readAsarEntry(hit.rel, entry, 'utf8');
            return { format, source, shortCircuit: true };
          }
        }
      }
      return nextLoad(url, context);
    },
  });
}

// Also expose an internal helper URL check for diagnostics.
globalThis.__dshrAsarVfs = {
  asarPath,
  asarUrl: pathToFileURL(asarPath).href,
  packedFiles: 0,
};
