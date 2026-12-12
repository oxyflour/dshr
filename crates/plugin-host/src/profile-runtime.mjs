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
  const [boot, cmdline, paths] = await Promise.all(['dsh-app-boot', 'dsh-cmdline', 'dsh-home-paths'].map(name => import(locked(name))));
  const home = paths.resolveDshHome();
  const dir = boot.resolveProfileDir(name, home);
  return { boot, cmdline, home, dir, root: join(dir, 'cordis.yml') };
}

function composeProfile({ boot, home, dir }, args, profile = boot.loadProfileDirectory('dsh', dir, installAnchor)) {
  const profileContext = { name: args.name, dir, home, cwd: args.workspace ?? process.cwd(), patchPath: profile.patchPath,
    installAnchor, startedBundles: profile.layers.map(layer => layer.packageName),
    overlays: args.overlays.flatMap(file => boot.loadOverlayPatches('dsh', file)), telemetryDisabledEnv: '1' };
  const initial = boot.readProfilePatches('dsh', profileContext, profile);
  return { profile, profileContext, entries: boot.composeEntries([initial]) };
}

async function bootProfile(location, args, suppressed, verifyHost) {
  const { boot, cmdline, root } = location;
  const { profile, profileContext, entries } = composeProfile(location, args);
  for (const entry of entries) {
    if (suppressed.has(entry.name)) profileContext.overlays.push({ id: entry.id, disabled: true });
  }
  const resolution = await boot.createRuntimeResolution({ installAnchor, profile });
  const readyListeners = new Set();
  let started = false;
  const context = await boot.boot('dsh', root, boot.readProfilePatches('dsh', profileContext, profile), async host => {
    host.provide('profileContext', profileContext);
    cmdline.provideCmdline(host, {
      args: [], exit: () => { throw Error('unexpected application exit in profile worker'); },
      ready: { onReady(listener) {
        if (started) {
          listener();
          return () => {};
        }
        readyListeners.add(listener);
        return () => readyListeners.delete(listener);
      } },
    });
    await host.plugin(boot.PluginPackages, { resolution });
    verifyHost?.(host, root);
  }, pathToFileURL(installAnchor).href);
  try {
    if (context.get('loader') === undefined) throw Error('profile has not reached application readiness');
    started = true;
    for (const listener of readyListeners) listener();
    readyListeners.clear();
    await context.get('hmr')?.runExclusive(async () => {});
    return context;
  } catch (error) {
    await context.fiber.dispose();
    throw error;
  }
}
