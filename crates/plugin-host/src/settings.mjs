import { Console } from 'node:console';
import { createHash } from 'node:crypto';
import { realpath, stat } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, relative, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';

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

async function fileStamp(path) {
  try {
    const file = await stat(path, { bigint: true });
    return [file.dev, file.ino, file.size, file.mtimeNs, file.ctimeNs].map(String);
  } catch (error) {
    if (error?.code !== 'ENOENT') throw error;
    return null;
  }
}

// Schema metadata can contain defaults for an entire object, including write-only fields.
function publicSchema(value) {
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map(publicSchema);
  return Object.fromEntries(Object.entries(value).map(([key, child]) => {
    if (key !== 'meta' || child === null || typeof child !== 'object') return [key, publicSchema(child)];
    const { default: _default, examples: _examples, ...metadata } = child;
    return [key, publicSchema(metadata)];
  }));
}

function describe(service, stamp) {
  return service.describe({ redactSecrets: true }).map(({ revision, schema, ...view }) => {
    // Schema reference IDs are allocated by the running process and change on reload.
    const snapshot = JSON.stringify([stamp, view], (_key, value) => {
      if (value === null || typeof value !== 'object' || Array.isArray(value)) return value;
      return Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]));
    });
    const token = createHash('sha256').update(snapshot).digest('hex');
    return { revision, view: { ...view, schema: publicSchema(schema), revision: token } };
  });
}

const fail = (code, message) => ({ ok: false, code, message });
const conflict = () => fail('SETTINGS_CONFLICT', 'Profile settings changed. Read them again before editing.');

async function invokeApprovedManagementTool(context, manager, operation) {
  const { schema, callId, arguments: args } = operation;
  const visible = ({ name, description, parameters }) => ({ name, description, parameters });
  const active = context.get('tools')?.definitions().find(tool => tool.name === 'plugin_manager');
  if (!active || !isDeepStrictEqual(visible(active), schema)) {
    return fail('PLUGIN_TOOL_UNAVAILABLE', 'Enable the locked tool-plugin-manager in the selected profile.');
  }
  let definition;
  const original = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-plugin-manager/tools')));
  // This facade lives for the single Rust-approved call. The profile-wide policy and tool registry stay untouched.
  original.apply({ pluginManager: manager, get: () => undefined,
    sandboxPolicy: { resolve: () => ({ mode: 'danger-full-access' }) },
    tools: { register(tool) { definition = tool; } },
  });
  if (!definition || !isDeepStrictEqual(visible(definition), schema)) {
    return fail('PLUGIN_TOOL_UNAVAILABLE', 'The locked plugin_manager definition does not match the published tool.');
  }
  try {
    const text = await definition.execute(args, { callId, signal: new AbortController().signal });
    if (typeof text !== 'string') throw Error('invalid plugin_manager result');
    return { ok: true, text };
  } catch (error) {
    const code = typeof error?.code === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/.test(error.code)
      ? error.code : 'TOOL_EXECUTION_FAILED';
    return fail(code, 'The locked plugin manager rejected the operation.');
  }
}

function packageChange({ application, changed, stage, target, enabled, restartReason, error,
  bundle, version, packageResult }) {
  return { ok: application !== 'failed' && application !== 'cancelled', application, changed, stage,
    target, enabled, restartReason, bundle, version, ...(error && { error: { code: error.code } }),
    ...(packageResult && { packageResult: { exitCode: packageResult.exitCode, logPath: packageResult.logPath,
      timedOut: packageResult.timedOut } }) };
}

async function manageProfilePlugins(context, profile, operation) {
  const manager = context.get('pluginManager');
  if (manager === undefined) return fail('PLUGIN_MANAGER_UNAVAILABLE', 'Enable plugin-manager in this profile.');
  if (operation.action === 'plugins') return { ok: true, profile, plugins: await manager.listPlugins() };
  if (operation.action === 'bundles') return { ok: true, profile, bundles: await manager.listBundles() };
  if (operation.action === 'approvedTool') return await invokeApprovedManagementTool(context, manager, operation);
  const { target, enabled } = operation;
  if (operation.action === 'installBundle') return { profile, ...packageChange(await manager.installBundle(operation.spec)) };
  if (operation.action === 'removeBundle') return { profile, ...packageChange(await manager.removeBundle(target)) };
  if (operation.action === 'updateBundle') {
    const { from, to, step, result, restore } = await manager.updateBundle(target, operation.version);
    return { profile, from, to, step, ...packageChange(result), ...(restore && { restore: packageChange(restore) }) };
  }
  const result = operation.action === 'setPlugin' ? await manager.setPluginEnabled(target, enabled)
    : await manager.setBundleEnabled(target, enabled);
  const { application, changed, restartReason, error } = result;
  return { ok: application !== 'failed' && application !== 'cancelled', profile, target, enabled,
    application, changed, restartReason, ...(error && { error: { code: error.code } }) };
}

async function runProfile(args) {
  const [boot, cmdline, paths] = await Promise.all(['dsh-app-boot', 'dsh-cmdline', 'dsh-home-paths'].map(name => import(locked(name))));
  const packages = args.pluginOperation === null ? ['dsh-settings', 'dsh-config-editor'] : ['dsh-plugin-manager'];
  for (const name of packages) locked(name);
  const home = paths.resolveDshHome();
  const dir = boot.resolveProfileDir(args.name, home);
  if (args.pluginOperation?.action === 'approvedTool'
    && relative(args.pluginOperation.profileDir, await realpath(dir)) !== '') {
    return fail('PLUGIN_PROFILE_CHANGED', 'The profile path changed before dispatch.');
  }
  const root = join(dir, 'cordis.yml');
  const discovered = boot.loadProfileDirectory('dsh', dir, installAnchor, { userLayer: false });
  const files = [join(dir, 'package.json'), discovered.patchPath, root, join(home, boot.PROFILE_PATCH_FILENAME),
    ...discovered.layers.flatMap(layer => layer.patchPaths), ...args.overlays];
  const stamp = async () => JSON.stringify(await Promise.all(files.map(async path => [path, await fileStamp(path)])));
  const before = await stamp();
  const profile = boot.loadProfileDirectory('dsh', dir, installAnchor);
  const profileContext = { name: args.name, dir, home, cwd: process.cwd(), patchPath: profile.patchPath,
    installAnchor, startedBundles: profile.layers.map(layer => layer.packageName),
    overlays: args.overlays.flatMap(file => boot.loadOverlayPatches('dsh', file)), telemetryDisabledEnv: '1' };
  const initial = boot.readProfilePatches('dsh', profileContext, profile);
  for (const entry of boot.composeEntries([initial])) {
    if (entry.name === '@deepseek-ai/dsh-headless') {
      profileContext.overlays.push({ id: entry.id, disabled: true });
    }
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
    if (args.pluginOperation !== null) {
      const manager = host.get('pluginPackages')?.packageOf('@deepseek-ai/dsh-plugin-manager', pathToFileURL(root).href);
      if (manager?.version !== dsh) throw Error('profile plugin-manager is not from the pinned release');
    }
  }, pathToFileURL(installAnchor).href);
  try {
    if (context.get('loader') === undefined) {
      throw Error('profile has not reached application readiness');
    }
    started = true;
    for (const listener of [...readyListeners]) listener();
    readyListeners.clear();
    // HMR queues initial file observations before readiness. Let them settle
    // before reading settings or closing this short-lived profile.
    await context.get('hmr')?.runExclusive(async () => {});
    if (args.pluginOperation !== null) return await manageProfilePlugins(context, args.name, args.pluginOperation);
    const service = context.get('settings');
    if (service === undefined || context.get('configEditor') === undefined) {
      return fail('SETTINGS_UNAVAILABLE', 'The profile must enable the locked settings and config-editor packages.');
    }
    if (await stamp() !== before) return conflict();
    const rows = describe(service, before);
    if (args.edit === null) {
      return { ok: true, profile: args.name, documentPath: service.documentPath, settings: rows.map(row => row.view) };
    }
    const { namespace, revision, operations } = args.edit;
    const selected = rows.find(row => row.view.ns === namespace);
    if (selected === undefined) return fail('SETTINGS_NOT_FOUND', 'No editable settings for that profile entry.');
    if (selected.view.revision !== revision) return conflict();
    try {
      // The pinned editor locks, rereads, and reconciles the patch. Its live revision
      // also detects writes that race the cross-process token check.
      await service.mutate(namespace, operations, selected.revision);
    } catch (error) {
      return error?.code === 'SETTINGS_CONFLICT' ? conflict()
        : fail('SETTINGS_EDIT_FAILED', 'The profile editor rejected the changes. Check the fields and overrides.');
    }
    const after = describe(service, await stamp()).find(row => row.view.ns === namespace);
    return { ok: true, profile: args.name, documentPath: service.documentPath, settings: after ? [after.view] : [] };
  } finally {
    await context.fiber.dispose();
  }
}

async function handle(operation, args) {
  if (operation === 'hello') return { dsh, cordis };
  if (operation !== 'profile/admin') throw Error('unsupported profile operation');
  try {
    return await runProfile(args);
  } catch {
    // Upstream diagnostics can include values from the profile or edit payload.
    if (args.pluginOperation !== null) return fail('PLUGIN_PROFILE_FAILED', 'Could not manage plugins in the initialized DSH profile.');
    return fail('SETTINGS_PROFILE_FAILED', 'Could not load settings from the initialized DSH profile.');
  }
}

await serveExecutor(handle, () => {});
