import { Console } from 'node:console';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

globalThis.console = new Console(process.stderr);
const require = createRequire(resolve(process.argv[1], 'package.json'));
const dsh = require('@deepseek-ai/dsh/package.json').version;
const cordis = '4.2.0';
if (dsh !== '0.3.0-rc.1') throw Error('incorrect DSH release');
function locked(name, version = dsh) {
  const pkg = '@deepseek-ai/' + name;
  if (require(pkg + '/package.json').version !== version) throw Error(`${name} requires ${version}`);
  return pathToFileURL(require.resolve(pkg));
}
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
    overlayPaths: [...args.overlays],
    telemetryDisabledEnv: '1' };
  const initial = boot.readProfilePatches('dsh', profileContext, profile);
  return { profile, profileContext, entries: boot.composeEntries([initial]) };
}
