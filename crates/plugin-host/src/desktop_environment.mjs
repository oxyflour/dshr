import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const runtime = process.argv[1];
const json = async path => JSON.parse(await readFile(path, 'utf8'));
const anchor = join(runtime, 'node_modules/@deepseek-ai/dsh/package.json');
const require = createRequire(anchor);

await serveExecutor(async (operation, args) => {
  if (operation === 'hello') {
    const [desktop, dsh, cordis] = await Promise.all([
      json(join(runtime, '../package.json')),
      json(anchor),
      json(require.resolve('@deepseek-ai/cordis/package.json')),
    ]);
    const build = dsh.version === '0.3.0-rc.1' ? '644b8bfaad077cfdef8e12e9a99185faddc444bc' : '3f85d888b1297107937d9bd5b853f7e733e179a4';
    if (desktop.name !== '@deepseek-ai/dsh-desktop' || desktop.version !== dsh.version || desktop.dshBuildCommit !== build) {
      throw Error('The environment reader requires the locked Desktop release');
    }
    return { dsh: dsh.version, cordis: cordis.version };
  }
  if (operation !== 'desktop/provider-environment') throw Error('Unsupported environment operation');
  const { loadLayeredEnv } = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
  // Apply the official bootstrap rules only inside this short-lived reader.
  process.env.DSH_HOME = args.home;
  const env = loadLayeredEnv('dshr', join(args.home, 'profiles', 'desktop'), () => {});
  const key = args.keyRef === null ? undefined : env.getFrom(args.keyRef, ['project-env', 'user-env']);
  const base = env.getFrom('DEEPSEEK_BASE_URL', ['user-env']);
  return { key: key?.value || null, baseUrl: base?.value ?? null };
}, async () => {});
