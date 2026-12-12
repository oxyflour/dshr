import { createHash } from 'node:crypto';
import { deepStrictEqual } from 'node:assert';
import { inspectDesktopArchive, readDesktopRelease } from '../../../tools/dsh/desktop-asar.mjs';
import baseline from '../../../docs/progress/evidence/m0.1/baseline.json' with { type: 'json' };

export { inspectDesktopArchive };
export const platform = process.platform;
export function verifyRelease(archive) {
  deepStrictEqual(readDesktopRelease(archive), baseline.appAsar);
}

export function verified(archive, path, digest) {
  const bytes = archive.readText(path);
  if (createHash('sha256').update(bytes).digest('hex') !== digest) {
    throw new Error('Unexpected locked Desktop entry: ' + path);
  }
  return bytes;
}
