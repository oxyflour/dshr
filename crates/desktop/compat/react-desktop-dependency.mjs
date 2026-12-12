import { createRequire } from 'node:module';
import { join } from 'node:path';
// Use the release's own Zod dependency. ASAR resolution is enabled only for
// this synchronous import, while every Client entry is still read as bytes.
export function requireDesktopDependency(archive, name) {
  const noAsar = process.noAsar;
  try {
    process.noAsar = false;
    return createRequire(join(archive, 'dsh', 'package.json'))(name);
  } finally {
    process.noAsar = noAsar;
  }
}
