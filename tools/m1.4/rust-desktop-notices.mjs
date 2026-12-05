import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';

const [destination] = process.argv.slice(2);
assert.ok(destination, 'Pass the destination Rust third-party notices file');
const meta = spawnSync('cargo', ['metadata', '--offline', '--locked', '--format-version', '1',
  '--filter-platform', 'x86_64-pc-windows-msvc'], { encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
assert.ifError(meta.error);
assert.equal(meta.status, 0, meta.stderr);
const { packages, resolve: graph } = JSON.parse(meta.stdout);
const nodes = new Map(graph.nodes.map((node) => [node.id, node]));
const roots = packages.filter(({ name, source }) => !source && ['dshr-desktop', 'dshr-agent-core'].includes(name));
assert.equal(roots.length, 2);
const pending = roots.map(({ id }) => id);
const seen = new Set();
while (pending.length) {
  const id = pending.pop();
  if (seen.has(id)) continue;
  seen.add(id);
  for (const { pkg, dep_kinds } of nodes.get(id).deps) {
    if (dep_kinds.some(({ kind }) => kind !== 'dev')) pending.push(pkg);
  }
}

const notices = ['DSHR Windows x64. Rust third-party dependency notices.'];
const dependencies = packages.filter(({ id, source }) => source && seen.has(id))
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
for (const dependency of dependencies) {
  const { name, version, license, license_file, manifest_path } = dependency;
  const root = dirname(manifest_path);
  const files = new Set(readdirSync(root, { withFileTypes: true })
    .filter((entry) => entry.isFile() && /^(LICENSE|COPYING|COPYRIGHT|NOTICE)([-_.].*|)$/i.test(entry.name))
    .map(({ name }) => join(root, name)));
  if (license_file) files.add(resolve(root, license_file));
  assert.ok(license || files.size, `${name}@${version} must have license information`);
  notices.push(`\n${'-'.repeat(72)}\n${name}@${version}\n${license ?? ''}`);
  for (const file of [...files].sort()) {
    notices.push(`${basename(file)}\n${readFileSync(file, 'utf8').trimEnd()}\n`);
  }
}
writeFileSync(resolve(destination), notices.join('\n') + '\n');
console.log(`Collected notices for ${dependencies.length} dependencies.`);
