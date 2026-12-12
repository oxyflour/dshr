import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const dsh = '0.2.2-rc.5', cordis = '4.1.0';
const require = createRequire(resolve(process.argv[1], 'package.json'));
function locked(name, version = dsh) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg + '/package.json').version !== version) throw Error(`${name} requires ${version}`);
  return pathToFileURL(require.resolve(pkg));
}
if (require('@deepseek-ai/dsh/package.json').version !== dsh) throw Error('incorrect DSH release');
locked('cordis', cordis);
const installAnchor = require.resolve('@deepseek-ai/dsh/package.json');

async function profileLocation(name) {
  const [boot, paths] = await Promise.all(['dsh-app-boot', 'dsh-home-paths'].map(name => import(locked(name))));
  const home = paths.resolveDshHome();
  const dir = boot.resolveProfileDir(name, home);
  return { boot, home, dir, root: join(dir, 'cordis.yml') };
}

function composeProfile({ boot, home, dir }, args, profile = boot.loadProfileDirectory('dsh', dir, installAnchor)) {
  const profileContext = { name: args.name, dir, home, cwd: args.workspace ?? process.cwd(), patchPath: profile.patchPath,
    installAnchor, startedBundles: profile.layers.map(layer => layer.packageName),
    overlays: args.overlays.flatMap(file => boot.loadOverlayPatches('dsh', file)), telemetryDisabledEnv: '1' };
  const initial = boot.readProfilePatches('dsh', profileContext, profile);
  return { profile, profileContext, entries: boot.composeEntries([initial]) };
}
