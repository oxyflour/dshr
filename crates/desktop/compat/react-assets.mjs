import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createHash } from 'node:crypto';
import { deepStrictEqual } from 'node:assert';
import { Script } from 'node:vm';
import { inspectDesktopArchive, readDesktopRelease } from '../../../tools/dsh/desktop-asar.mjs';

export { inspectDesktopArchive, Script };
export const readShortcuts = home => readFile(join(home, 'keybindings.json'), 'utf8');
export function verifiedBase64(archive, path, digest) {
  const bytes = archive.readBytes(path);
  if (createHash('sha256').update(bytes).digest('hex') !== digest) throw new Error('Unexpected locked asset: ' + path);
  return bytes.toString('base64');
}
export const platform = process.platform;
export function verifyRelease(archive) {
  const info = readDesktopRelease(archive);
  deepStrictEqual(
    { desktop: info.desktop, bundledCli: info.bundledCli, release: info.release },
    {
      desktop: { name: '@deepseek-ai/dsh-desktop', version: '0.3.0-rc.1' },
      bundledCli: { name: '@deepseek-ai/dsh', version: '0.3.0-rc.1' },
      release: {
        schemaVersion: 1,
        version: '0.3.0-rc.1',
        hostProtocolVersion: 5,
        nodeVersion: '24.22.3',
        pnpmVersion: '11.28.5',
      },
    },
  );
}

export function verified(archive, path, digest) {
  const bytes = archive.readText(path);
  if (createHash('sha256').update(bytes).digest('hex') !== digest) {
    throw new Error('Unexpected locked Desktop entry: ' + path);
  }
  return bytes;
}
