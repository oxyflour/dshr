import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isDeepStrictEqual } from 'node:util';

// Only the Rust selection crosses the activation boundary. Never hand the
// desktop root include, executable expressions or user module URLs to Loader.
const activeEntries = new Map();
const profileUsers = new Map();
let graphTail = Promise.resolve();
let loaderReady;

function changeGraph(change) {
  const task = graphTail.then(change);
  graphTail = task.catch(() => {});
  return task;
}

let defaultProfile;
function desktopComposition(location) {
  const { boot, dir } = location;
  const args = { name: 'desktop', overlays: [] };
  if (existsSync(join(dir, 'package.json'))) return composeProfile(location, args);
  // Resolve the shipped template once, without changing a fresh user profile.
  if (!defaultProfile) {
    const scratch = mkdtempSync(join(tmpdir(), 'dshr-profile-'));
    try {
      boot.initProfile(scratch, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-web-app']);
      defaultProfile = boot.loadProfileDirectory('dsh', scratch, installAnchor);
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  }
  const patchPath = join(dir, boot.PROFILE_PATCH_FILENAME);
  const patches = existsSync(patchPath) ? boot.loadOverlayPatches('dsh', patchPath) : [];
  return composeProfile(location, args, { ...defaultProfile, name: args.name, dir, patchPath, patches });
}

async function prepareLoader({ boot }, { profile, profileContext }) {
  const { default: Loader } = await import(locked('cordis-plugin-loader', '1.1.0'));
  const environment = await import(locked('dsh-launch-environment'));
  const resolution = await boot.createRuntimeResolution({ installAnchor, profile });
  root.baseUrl = new URL('./', pathToFileURL(installAnchor)).href;
  root.provide('profileContext', profileContext);
  root.provide(environment.DSH_LAUNCH_ENVIRONMENT_KEY, environment.createLaunchEnvironmentSnapshot([]));
  await root.plugin(Loader);
  await root.plugin(boot.PluginPackages, { resolution });
}

function containsExpression(value) {
  return value && typeof value === 'object' &&
    (Object.hasOwn(value, '__jsExpr') || Object.values(value).some(containsExpression));
}

// Read only the registrations requested by Core. This operation never mounts
// a plugin, even when a patch substitutes a package or adds a new entry.
async function inspectEntries() {
  const location = await profileLocation('desktop');
  if (existsSync(location.root) && location.boot.loadOverlayPatches('dsh', location.root).length) {
    throw Error('Cannot resolve root overrides for native services');
  }
  return desktopComposition(location).entries;
}

// Metadata only. Keep executable expressions inert and expose only the package
// identities selected by Core. Scoped registrations override global defaults.
async function projectProfile({ preset, locked: pinned, packages, global = [], isolated = [] }) {
  const entries = await inspectEntries();
  const registry = entries.find(row => row.id === 'agent-preset-registry' &&
    row.name === '@deepseek-ai/dsh-agent-preset-registry' && !row.disabled);
  const selected = preset ?? (pinned ? undefined : registry?.config?.default);
  const rows = new Map();
  function collect(entries, scoped, inherited = false) {
    for (const row of entries) {
      if (row.disabled === true) continue;
      const local = scoped && row.group === true && row.isolate && typeof row.isolate === 'object' &&
        Object.entries(row.isolate).every(([name, value]) => value === true && isolated.includes(name));
      const restricted = inherited || row.disabled != null && row.disabled !== false ||
        row.inject != null || row.intercept != null || (row.isolate != null && !local);
      if (row.group === true) {
        collect(row.config, scoped, restricted);
        continue;
      }
      if (!packages.includes(row.name) || scoped && global.includes(row.name)) continue;
      if (restricted || rows.has(row.name)) throw Error('Ambiguous profile service: ' + row.name);
      rows.set(row.name, row.config ?? {});
    }
  }
  collect(entries, false);
  if (selected != null) {
    const matches = entries.filter(row => row.name === '@deepseek-ai/dsh-agent-preset' &&
      !row.disabled && row.config?.id === selected);
    if (!registry || matches.length !== 1) throw Error('Unavailable preset: ' + selected);
    const plugins = matches[0].config.plugins;
    const { entryListProblem } = await import(locked('dsh-agent-preset-registry'));
    const problem = entryListProblem(plugins);
    if (problem) throw Error(problem);
    const global = new Map(rows);
    rows.clear();
    collect(plugins, true);
    for (const [name, config] of global) if (!rows.has(name)) rows.set(name, config);
  }
  return Object.fromEntries(rows);
}

async function inspectProfile(grants) {
  const entries = await inspectEntries();
  for (const { id } of grants) {
    const matches = entries.filter(entry => entry.id === id);
    if (matches.length !== 1 || ['inject', 'intercept', 'isolate'].some(key => matches[0][key] != null)) {
      throw Error('Unsupported native registration: ' + id);
    }
  }
  return selectEntries(entries, grants);
}

function selectEntries(entries, grants) {
  const byId = new Map(entries.map(entry => [entry.id, entry]));
  const selected = [];
  for (const { id, name, required, overrides, preset } of grants) {
    const parent = preset && byId.get(preset);
    const entry = !preset ? byId.get(id)
      : parent?.name === '@deepseek-ai/dsh-agent-preset' && !parent.disabled
        && parent.config?.plugins?.find(plugin => plugin.id === id);
    if (!entry || entry.disabled === true || entry.group === true || entry.name !== name) {
      if (required) throw Error('Required profile registration unavailable: ' + id);
      continue;
    }
    if (entry.disabled != null && entry.disabled !== false) throw Error('Invalid activation rule: ' + id);
    if (entry.config != null && (Array.isArray(entry.config) || typeof entry.config !== 'object')) {
      throw Error('Invalid profile configuration: ' + id);
    }
    const config = { ...entry.config, ...overrides };
    if (containsExpression(config)) {
      throw Error('Unsupported profile expression: ' + id);
    }
    selected.push({ id, name, config });
  }
  return selected;
}

async function unloadEntries(ids) {
  for (const id of ids.toReversed()) {
    const live = activeEntries.get(id);
    if (--live.users > 0) continue;
    activeEntries.delete(id);
    root.loader.remove(id);
  }
  if (ids.length) await root.loader.await();
}

async function acquireProfile({ token, grants, services }, signal, provide) {
  if (profileUsers.has(token)) throw Error('Duplicate profile owner');
  const location = await profileLocation('desktop');
  const composition = desktopComposition(location);
  const selected = selectEntries(composition.entries, grants);
  await (loaderReady ??= prepareLoader(location, composition));
  const ids = [];
  let bridge;
  try {
    if (provide) {
      if ([...profileUsers.values()].some(owner => owner.bridge)) throw Error('Core subscription already active');
      bridge = await root.plugin({ name: 'core-services', apply: provide });
    }
    for (const entry of selected) {
      signal.throwIfAborted();
      const existing = activeEntries.get(entry.id);
      if (existing) {
        if (!isDeepStrictEqual(existing.entry, entry)) throw Error('Profile registration changed: ' + entry.id);
        existing.users++;
      } else {
        locked(entry.name.slice('@deepseek-ai/'.length));
        await root.loader.create(structuredClone(entry));
        activeEntries.set(entry.id, { users: 1, entry });
      }
      ids.push(entry.id);
    }
    await root.loader.await();
    signal.throwIfAborted();
    for (const name of services) {
      if (!root.get(name)) throw Error('Required Cordis service unavailable: ' + name);
    }
    profileUsers.set(token, { ids, grants, selected, location, services, bridge, pending: new Set() });
    return ids;
  } catch (error) {
    try { await unloadEntries(ids); } finally { await bridge?.dispose(); }
    throw error;
  }
}

async function releaseProfile(token) {
  const owner = profileUsers.get(token);
  if (!owner) return;
  profileUsers.delete(token);
  await Promise.allSettled(owner.pending);
  try { await unloadEntries(owner.ids); } finally { await owner.bridge?.dispose(); }
}

function withProfile(token, run) {
  const owner = profileUsers.get(token);
  if (!owner || owner.expired) throw Error('Expired profile registration');
  try {
    const current = selectEntries(desktopComposition(owner.location).entries, owner.grants);
    if (!isDeepStrictEqual(current, owner.selected)) throw Error('Desktop profile changed');
  } catch (error) {
    owner.expired = true;
    throw error;
  }
  const task = Promise.resolve().then(() => run(owner));
  owner.pending.add(task);
  return task.finally(() => owner.pending.delete(task));
}
