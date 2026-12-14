import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { closeSync, fstatSync, openSync, readFileSync, readSync } from 'node:fs';
import { join } from 'node:path';

export function inspectDesktopArchive(path, inspect) {
  const archive = openSync(path, 'r');
  try {
    const archiveSize = fstatSync(archive).size;

    function read(size, offset) {
      assert.ok(Number.isSafeInteger(size) && size >= 0);
      assert.ok(Number.isSafeInteger(offset) && offset >= 0 && size <= archiveSize - offset);
      const bytes = Buffer.alloc(size);
      assert.equal(readSync(archive, bytes, 0, size, offset), size, 'truncated ASAR record');
      return bytes;
    }

    // The ASAR starts with a Pickle holding the header size, then the JSON header Pickle.
    const headerSize = read(8, 0).readUInt32LE(4);
    const header = read(headerSize, 8);
    const jsonSize = header.readUInt32LE(4);
    assert.ok(jsonSize <= headerSize - 8, 'invalid ASAR header');
    const tree = JSON.parse(header.toString('utf8', 8, 8 + jsonSize));
    const contentOffset = 8 + headerSize;

    function entry(path) {
      return path.split('/').reduce((directory, name) => (
        directory?.files && Object.hasOwn(directory.files, name) ? directory.files[name] : undefined
      ), tree);
    }

    function list(path) {
      const directory = entry(path);
      assert.ok(directory?.files, `${path} must be an ASAR directory`);
      return Object.keys(directory.files).sort();
    }

    function readBytes(name) {
      const file = entry(name);
      assert.ok(file, `${name} is missing from app.asar`);
      if (file.unpacked) {
        const parts = name.split('/');
        assert.ok(parts.every((part) => part && part !== '.' && part !== '..' && !/[:\\\0]/u.test(part)));
        const bytes = readFileSync(join(`${path}.unpacked`, ...parts));
        assert.equal(bytes.length, file.size, `${name} has an unexpected unpacked size`);
        assert.equal(file.integrity?.algorithm, 'SHA256', `${name} needs a SHA-256 digest`);
        assert.equal(createHash('sha256').update(bytes).digest('hex'), file.integrity.hash);
        return bytes;
      }
      assert.ok(file.offset !== undefined, `${name} must be an ASAR file`);
      return read(file.size, contentOffset + Number(file.offset));
    }

    const readText = (name) => readBytes(name).toString('utf8');
    return inspect({ archiveSize, contentOffset, entry, list, readBytes, readText, readJson: (path) => JSON.parse(readText(path)) });
  } finally {
    closeSync(archive);
  }
}

export function readDesktopRelease(archive) {
  const desktop = archive.readJson('package.json');
  const runtime = archive.readJson('dsh/desktop-runtime.json');
  const cli = archive.readJson('dsh/node_modules/@deepseek-ai/dsh/package.json');
  assert.equal(desktop.version, runtime.release.version);
  assert.equal(cli.version, runtime.release.version);
  return {
    desktop: { name: desktop.name, version: desktop.version },
    bundledCli: { name: cli.name, version: cli.version },
    platform: runtime.platform,
    arch: runtime.arch,
    release: runtime.release,
  };
}

export function readLockedDesktopRelease(archive) {
  const baselinePath = new URL('../../docs/progress/evidence/m0.1/baseline.json', import.meta.url);
  const baseline = JSON.parse(readFileSync(baselinePath, 'utf8'));
  const release = readDesktopRelease(archive);
  assert.deepEqual(release, baseline.appAsar, 'app.asar does not match the locked Desktop baseline');
  return { tag: baseline.tag, commit: baseline.tagCommit, ...release };
}
