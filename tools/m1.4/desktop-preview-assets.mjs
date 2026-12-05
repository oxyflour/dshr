import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { inspectDesktopArchive, readLockedDesktopRelease } from '../dsh/desktop-asar.mjs';

const [executable, stage] = process.argv.slice(2);
assert.ok(executable && stage, 'Pass the locked Desktop executable and MSI staging directory');
const archive = join(dirname(resolve(executable)), 'resources', 'app.asar');
const ripgrep = 'dsh/node_modules/@vscode/ripgrep-win32-x64';
inspectDesktopArchive(archive, (asar) => {
  readLockedDesktopRelease(asar);
  assert.equal(asar.readJson('package.json').dshBuildCommit, '3f85d888b1297107937d9bd5b853f7e733e179a4');
  const binary = `${ripgrep}/bin/rg.exe`;
  const path = join(`${archive}.unpacked`, ...binary.split('/'));
  const bytes = readFileSync(path);
  const hash = createHash('sha256').update(bytes).digest('hex');
  const entry = asar.entry(binary);
  assert.equal(entry.unpacked, true);
  assert.equal(entry.integrity.algorithm, 'SHA256');
  assert.equal(entry.size, bytes.length);
  assert.equal(hash, entry.integrity.hash);
  assert.equal(hash, '02d94a840a6c206f6b5471048b636f6182d586864538693c0b86db0ba9908f24');
  writeFileSync(join(stage, 'dshr-rg.exe'), bytes);
  writeFileSync(join(stage, 'RIPGREP-LICENSE.txt'), asar.readText(`${ripgrep}/LICENSE`));
});
