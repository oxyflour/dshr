import assert from 'node:assert/strict';
import { closeSync, openSync, readSync } from 'node:fs';

const archive = openSync(process.argv[2], 'r');

function read(size, offset) {
  const bytes = Buffer.alloc(size);
  assert.equal(readSync(archive, bytes, 0, size, offset), size);
  return bytes;
}

try {
  // An ASAR starts with a Pickle containing the header size, followed by its JSON header.
  const headerSize = read(8, 0).readUInt32LE(4);
  const header = read(headerSize, 8);
  const tree = JSON.parse(header.subarray(8, 8 + header.readUInt32LE(4)));
  const contentOffset = 8 + headerSize;

  function readManifest(path) {
    const entry = path.split('/').reduce((directory, name) => directory.files[name], tree);
    assert.ok(entry.offset !== undefined, `${path} must be packed into app.asar`);
    return JSON.parse(read(entry.size, contentOffset + Number(entry.offset)));
  }

  const desktop = readManifest('package.json');
  const runtime = readManifest('dsh/desktop-runtime.json');
  const cli = readManifest('dsh/node_modules/@deepseek-ai/dsh/package.json');
  assert.equal(desktop.version, runtime.release.version);
  assert.equal(cli.version, runtime.release.version);
  console.log(JSON.stringify({
    desktop: { name: desktop.name, version: desktop.version },
    bundledCli: { name: cli.name, version: cli.version },
    platform: runtime.platform,
    arch: runtime.arch,
    release: runtime.release,
  }, null, 2));
} finally {
  closeSync(archive);
}
