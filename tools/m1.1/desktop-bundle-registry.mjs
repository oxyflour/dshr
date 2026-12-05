import { once } from 'node:events';
import { appendFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { startPluginBundleRegistry } from '../dsh/plugin-bundle-registry.mjs';

const home = process.argv[2];
const archive = join(dirname(process.execPath), 'resources', 'app.asar');
const anchor = join(archive, 'dsh', 'node_modules', '@deepseek-ai', 'dsh', 'package.json');
const resolve = createRequire(anchor).resolve;
const { initProfile } = await import(pathToFileURL(resolve('@deepseek-ai/dsh-app-boot')));
const profile = join(home, 'official-desktop', 'profiles', 'desktop');
const registry = await startPluginBundleRegistry(join(home, 'tarballs'), { client: true });

try {
  initProfile(profile, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-web-app']);
  await writeFile(join(profile, 'cordis.patch.yml'), JSON.stringify([
    { id: 'plugin-manager', config: { registry: registry.url, fallbackRegistries: [], idleTimeoutMs: 20_000 } },
  ]));
  await appendFile(join(profile, 'pnpm-workspace.yaml'), `storeDir: ${JSON.stringify(join(profile, 'store'))}\n` +
    `registry: ${registry.url}\nignoreScripts: true\nverifyDepsBeforeRun: false\nfetchRetries: 0\n`);
  await writeFile(join(profile, '.npmrc'), `registry=${registry.url}\n`);
  process.stdout.write(registry.url + '\n');
  process.stdin.resume();
  await once(process.stdin, 'end');
  await writeFile(join(home, 'registry-requests.json'), JSON.stringify(registry.requests));
} finally {
  await registry.close();
}
