import { parse } from 'yaml';
import { inspectDesktopArchive } from '../dsh/desktop-asar.mjs';

// Read declarations as data. Never run a factory to determine its authority.
export function declarations(code) {
  const literals = new Map([...code.matchAll(/\b(\w+)\s*=\s*[`'"]([\w-]+)[`'"]/g)].map(m => [m[1], m[2]]));
  const slots = new Set();
  for (const match of code.matchAll(/\bslots\.(?:inject|register|registerFactory)\(\s*(?:\{\s*name:\s*)?[`'"]([\w.-]+)[`'"]/g)) slots.add(match[1]);
  const forms = new Set();
  for (const match of code.matchAll(/\bconfigForms\.get\(\s*(?:[`'"]([\w-]+)[`'"]|(\w+))\s*\)/g)) {
    const ns = match[1] ?? literals.get(match[2]);
    if (ns) forms.add(ns);
  }
  const inject = code.match(/\b(?:const|var|let) inject=\[([^\]]*)\]/)?.[1] ?? '';
  const services = [...inject.matchAll(/[`'"]([\w.:-]+)[`'"]/g)].map(m => m[1]);
  return { slots: [...slots], forms: [...forms], services };
}

export function clientRegistry(path, index) {
  return inspectDesktopArchive(path, archive => {
    const entries = new Map();
    for (const layer of ['base', 'web-app', 'desktop-host']) {
      const rows = parse(archive.readText('dsh/node_modules/@deepseek-ai/dsh-' + layer + '/cordis.patch.yml'),
        { logLevel: 'error' }); // !!js conditions remain inert. Core evaluates the profile separately.
      for (const patch of rows) for (const { id, name } of patch.insert ?? []) {
        if (id && name?.startsWith('@deepseek-ai/dsh-')) entries.set(id, name);
      }
    }
    const clients = [];
    for (const [id, name] of entries) {
      const file = 'dsh/node_modules/' + name + '/lib/client.js';
      if (!index.files[file] || !name.startsWith('@deepseek-ai/dsh-client-')) continue;
      const { slots, forms, services } = declarations(archive.readText(file));
      const grants = forms.filter(ns => /^@deepseek-ai\/dsh-[\w-]+$/.test(entries.get(ns)))
        .map(ns => [ns, entries.get(ns)]);
      clients.push({ id, name, digest: index.files[file].sha256, slots, services, grants });
    }
    return clients;
  });
}
