import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import posix from 'node:path/posix';
import { inspectDesktopArchive, readLockedDesktopRelease } from '../dsh/desktop-asar.mjs';

const [archivePath] = process.argv.slice(2);
assert.ok(archivePath && process.argv.length === 3, 'usage: node desktop-inventory.mjs app.asar');
const scope = 'dsh/node_modules/@deepseek-ai';

function packageEntry(archive, directory, target) {
  assert.equal(typeof target, 'string', `${directory} must provide a concrete artifact path`);
  const path = posix.join(directory, target);
  assert.ok(path.startsWith(`${directory}/`), `${target} leaves ${directory}`);
  const entry = archive.entry(path);
  assert.ok(entry?.offset !== undefined || entry?.unpacked, `${path} is missing from app.asar`);
  return { path: posix.relative(directory, path), unpacked: entry.unpacked === true };
}

const inventory = inspectDesktopArchive(archivePath, (archive) => {
  const upstream = readLockedDesktopRelease(archive);

  const packages = archive.list(scope).map((name) => {
    const directory = `${scope}/${name}`;
    const manifest = archive.readJson(`${directory}/package.json`);
    assert.equal(manifest.name, `@deepseek-ai/${name}`);
    const { bundle, client } = manifest.dsh ?? {};
    const bundlePatches = bundle?.patch === undefined ? [] : [bundle.patch].flat();
    const clientExport = manifest.exports?.['./client'];
    return {
      name: manifest.name,
      version: manifest.version,
      ...(bundle && {
        bundle: { ...bundle, patch: bundlePatches.map((path) => packageEntry(archive, directory, path)) },
      }),
      ...(client && {
        client: {
          ...client,
          entry: packageEntry(archive, directory, clientExport?.default ?? clientExport),
        },
      }),
    };
  });
  const frontend = 'dsh/node_modules/@deepseek-ai/dsh-web-frontend';
  return {
    upstream,
    counts: {
      packages: packages.length,
      bundles: packages.filter((entry) => entry.bundle).length,
      clientEntries: packages.filter((entry) => entry.client).length,
    },
    webEntrypoint: `${frontend}/${packageEntry(archive, frontend, 'dist/index.html').path}`,
    packages,
  };
});

const archiveHash = createHash('sha256');
for await (const bytes of createReadStream(archivePath)) archiveHash.update(bytes);
console.log(JSON.stringify({ archiveSha256: archiveHash.digest('hex'), ...inventory }, null, 2));
