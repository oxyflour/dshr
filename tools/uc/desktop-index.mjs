import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { posix } from 'node:path';
import { inspectDesktopArchive } from '../dsh/desktop-asar.mjs';

// One trusted distribution supplies both the renderer and the business Clients.
export function desktopIndex(path) {
  const bytes = readFileSync(path);
  const sha256 = data => createHash('sha256').update(data).digest('hex');
  if (sha256(bytes) !== 'dcba596dba0a2658307a1565ff0bce2b01303d826e6b8fe52d977cff6eda4e96') {
    throw new Error('Unexpected Desktop 0.3.0-rc.5 archive');
  }
  return inspectDesktopArchive(path, archive => {
    const base = archive.contentOffset;
    const files = {};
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
      'theme/src/styles/gradient-shadow-text.css',
      'chat/lib/assets/running-whale@2x-06738fa29b2f.png', 'brand-official/lib/assets/breach-atlas-43c5305a3d4d.webp']) {
      add('dsh/node_modules/@deepseek-ai/dsh-client-ui-' + name);
    }
    // Inert profile declarations for native menus. Never import the application.
    for (const bundle of ['base', 'web-app']) {
      const root = 'dsh/node_modules/@deepseek-ai/dsh-' + bundle;
      add(root + '/package.json');
      add(root + '/cordis.patch.yml');
    }
    add('dsh/node_modules/@deepseek-ai/dsh-web-app/cua.patch.yml');
    for (const name of ['standard', 'ptc', 'minimal', 'cordis', 'chat']) {
      add('dsh/node_modules/@deepseek-ai/dsh-web-app/presets/' + name + '.patch.yml');
    }
    const scope = 'dsh/node_modules/@deepseek-ai';
    add(scope + '/dsh-client-ui-sidebar-documentpreview/lib/client.excel.js');
    add(scope + '/dsh-client-ui-react/lib/client.react-virtual.js');
    const primitives = scope + '/dsh-client-ui-primitives/lib';
    for (const file of archive.list(primitives)) {
      if (/^client[.][a-z-]+[.]js$/.test(file)) add(primitives + '/' + file);
    }
    for (const pkg of archive.list(scope).filter(name => name.startsWith('dsh-')).sort()) {
      const entry = scope + '/' + pkg + '/lib/client.js';
      if (archive.entry(entry)) add(entry);
    }
    return { size: bytes.length, files };
  });
}
