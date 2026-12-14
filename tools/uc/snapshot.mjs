import assert from 'node:assert/strict';
import ts from 'typescript';
import { parseDocument } from 'yaml';
import { blobs, digest } from './source.mjs';

export function patch(text) {
  const doc = parseDocument(text, {
    customTags: [{ tag: 'tag:yaml.org,2002:js', resolve: expression => ({ expression }) }],
  });
  if (doc.errors.length || doc.warnings.length) throw doc.errors[0] ?? doc.warnings[0];
  return doc.toJS({ maxAliasCount: 50 });
}

export function compose(...layers) {
  const entries = new Map();
  for (const layer of layers) for (const op of layer) {
    if (op.insert) {
      assert.deepEqual(Object.keys(op), ['insert']);
      for (const row of op.insert) {
        assert.ok(row.id && !entries.has(row.id), 'duplicate or missing id ' + row.id);
        entries.set(row.id, row);
      }
    } else {
      assert.ok(entries.has(op.id), 'missing patch target ' + op.id);
      entries.set(op.id, { ...entries.get(op.id), ...op });
    }
  }
  return Object.fromEntries(entries);
}

// Syntax observations, not runtime registration or type resolution.
export function contracts(path, text) {
  const file = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, false);
  const result = {};
  function add(key, value) {
    (result[key] ??= []).push(value);
  }
  function visit(node) {
    if (ts.isClassDeclaration(node) && node.name) {
      for (const member of node.members) {
        if (!member.name) continue;
        if (ts.isPropertyDeclaration(member) && member.name.getText(file) === 'inject')
          add('inject:' + node.name.text, member.getText(file));
        if (!ts.isMethodDeclaration(member) ||
          !ts.getDecorators(member)?.some(d => /^@Remote\b/.test(d.getText(file)))) continue;
        const signature = text.slice(member.getStart(file), member.body?.getStart(file) ?? member.end);
        add('Remote:' + node.name.text + '.' + member.name.getText(file), signature.trim());
      }
    }
    if (ts.isInterfaceDeclaration(node) || ts.isTypeAliasDeclaration(node)) {
      const name = node.name.text;
      const kind = /Remote|Slot|Event|Service|Tool|Config|Context/.exec(name)?.[0] ?? 'type';
      add(kind + ':' + name, digest(node.getText(file)));
      if (ts.isInterfaceDeclaration(node)) for (const member of node.members) {
        if (!member.name) continue;
        const id = name + '.' + member.name.getText(file);
        add('member:' + id, member.getText(file));
      }
    }
    if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
      const method = node.expression.name.text;
      if (/^(provide|inject|register|define|emit|on|slot|tool|remote|handle|intercept)$/.test(method)) {
        const arg = node.arguments[0];
        const name = arg && ts.isStringLiteralLike(arg) ? arg.text : '<dynamic>';
        add(method + ':' + name, digest(node.expression.getText(file)));
      }
    }
    ts.forEachChild(node, visit);
  }
  visit(file);
  if (file.parseDiagnostics.length) result.parseErrors = file.parseDiagnostics.map(d => d.code);
  return result;
}

export function snapshot(pin) {
  const packages = {}, layers = {}, files = {}, api = {}, guides = {}, runtime = {};
  for (const [path, id, text] of blobs(pin)) {
    if (path.startsWith('docs/')) {
      guides[path] = id;
      continue;
    }
    if (/^(packages\/[^/]+\/[^/]+|apps\/[^/]+|vendor\/cordis)\/package.json$/.test(path)) {
      const { name, version, engines, exports: entry, dependencies, peerDependencies, optionalDependencies,
        devDependencies, main, types } = JSON.parse(text);
      packages[path] = { name, version, engines, entry, main, types, dependencies, peerDependencies,
        optionalDependencies, reactDev: devDependencies?.react, blob: id };
      continue;
    }
    const bundle = /^packages\/bundle\/(base|headless|web-app)\/cordis.patch.yml$/.exec(path);
    if (bundle) layers[bundle[1]] = patch(text);
    files[path] = id;
    if (path === 'apps/desktop/src/host-protocol.ts')
      runtime.host = Number(/DESKTOP_HOST_PROTOCOL_VERSION\s*=\s*(\d+)/.exec(text)?.[1]);
    if (path === 'packages/session/session-format-catalog/src/generated.ts')
      runtime.session = Number(/currentVersion:\s*(\d+)/.exec(text)?.[1]);
    if (path === 'packages/session/session-persistence-jsonl/src/format.ts')
      runtime.origins = [...text.matchAll(/\.origin === '([^']+)'/g)].map(m => m[1]);
    if (/\.[cm]?tsx?$/.test(path)) {
      const observations = contracts(path, text);
      if (Object.keys(observations).length) api[path] = observations;
    }
  }
  for (const app of ['cli', 'desktop'])
    assert.equal('dsh-v' + packages['apps/' + app + '/package.json'].version, pin.tag);
  runtime.node = packages['apps/cli/package.json'].engines.node;
  runtime.cordis = packages['vendor/cordis/package.json'].version;
  const react = packages['packages/client/ui-react/package.json'] ?? packages['packages/client/web/package.json'];
  runtime.reactDev = react.reactDev;
  assert.ok(runtime.reactDev);
  assert.ok(runtime.host && runtime.session && runtime.origins?.length);
  const profiles = { base: compose(layers.base), headless: compose(layers.base, layers.headless),
    web: compose(layers.base, layers['web-app']) };
  return { pin, runtime, packages, layers, profiles, files, api, guides };
}
