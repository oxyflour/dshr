import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isDeepStrictEqual } from 'node:util';

// Only the Rust selection crosses the activation boundary. Never hand the
// desktop root include, executable expressions or ungranted URLs to Loader.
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

async function prepareLoader({ boot }, { profileContext }) {
  const { default: Loader } = await import(locked('cordis-plugin-loader', '1.1.0'));
  const environment = await import(locked('dsh-launch-environment'));
  // This graph contains only the locked installation's packages. A local
  // profile contributes configuration, never an alternative module path.
  const resolution = await boot.createRuntimeResolution({ installAnchor });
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
function inspectComposition(location) {
  if (existsSync(location.root) && location.boot.loadOverlayPatches('dsh', location.root).length) {
    throw Error('Cannot resolve root overrides for native services');
  }
  return desktopComposition(location);
}

async function inspectEntries() {
  return inspectComposition(await profileLocation('desktop')).entries;
}

// Parse the same definitions for read-only consumers and live leases. Never
// register a preset with DSH: its registry would eagerly mount the whole tree.
async function presetDefinitions(entries) {
  const registry = entries.filter(row => row.name === '@deepseek-ai/dsh-agent-preset-registry' &&
    row.disabled !== true);
  const presets = new Map();
  if (!registry.length) return { presets };
  const plain = row => (row.disabled == null || row.disabled === false) &&
    row.inject == null && row.intercept == null && row.isolate == null && !row.group;
  if (registry.length !== 1 || registry[0].id !== 'agent-preset-registry' || !plain(registry[0])) {
    throw Error('Ambiguous preset registry');
  }
  const preferred = registry[0].config?.default;
  if (typeof preferred !== 'string') throw Error('Invalid default preset');
  const [{ default: Preset }, { entryListProblem }] = await Promise.all([
    import(locked('dsh-agent-preset')), import(locked('dsh-agent-preset-registry')),
  ]);
  for (const row of entries) {
    if (row.name !== '@deepseek-ai/dsh-agent-preset' || row.disabled === true) continue;
    if (!plain(row)) throw Error('Unsupported preset bindings: ' + row.id);
    const definition = Preset.Config(structuredClone(row.config));
    if (!definition.id || presets.has(definition.id)) throw Error('Ambiguous preset: ' + definition.id);
    const problem = entryListProblem(definition.plugins);
    if (problem) throw Error(problem);
    presets.set(definition.id, definition.plugins);
  }
  return { preferred, presets };
}

// Only opaque membership crosses the boundary, never arbitrary plugin
// configuration. Distinct configurations cannot share one live registration.
async function scopedBindings(entries, grants) {
  const { preferred, presets } = await presetDefinitions(entries);
  const bindings = [];
  for (const { scoped, id, name } of grants) {
    if (!scoped) continue;
    let source;
    const members = [];
    for (const [preset, plugins] of presets) {
      const matches = plugins.filter(row => row.id === id);
      if (matches.length > 1) throw Error('Duplicate preset registration: ' + id);
      const row = matches[0];
      if (!row || row.name !== name || row.disabled === true || row.group) continue;
      if (row.disabled != null && row.disabled !== false) throw Error('Invalid activation rule: ' + id);
      const active = { ...row, disabled: false };
      if (source && !isDeepStrictEqual(active, source)) throw Error('Conflicting preset registrations: ' + id);
      source = active;
      members.push(preset);
    }
    bindings.push({ id, members });
  }
  return { preferred: preferred ?? null, presets: [...presets.keys()], bindings };
}

// Metadata only. Keep executable expressions inert and expose only the package
// identities selected by Core. Scoped registrations override global defaults.
async function projectProfile({ preset, locked: pinned, packages, global = [], isolated = [] }) {
  const entries = await inspectEntries();
  const { preferred, presets } = await presetDefinitions(entries);
  const selected = preset ?? (pinned ? undefined : preferred);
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
    const plugins = presets.get(selected);
    if (!plugins) throw Error('Unavailable preset: ' + selected);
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

function selectEntries(entries, grants, roster) {
  const byId = new Map(entries.map(entry => [entry.id, entry]));
  if (byId.size !== entries.length) throw Error('Duplicate Desktop registration');
  const selected = [];
  const enabled = new Set();
  for (const { id, name, required, overrides, scoped, provides, extends: target } of grants) {
    if (target && !enabled.has(target)) {
      if (required) throw Error('Missing extension target: ' + target);
      continue;
    }
    const member = scoped && roster.bindings.find(binding => binding.id === id)?.members[0];
    const entry = !scoped ? byId.get(id) : member && entries.find(row =>
      row.name === '@deepseek-ai/dsh-agent-preset' && row.disabled !== true &&
      row.config?.id === member)?.config.plugins.find(plugin => plugin.id === id);
    if (!entry || entry.disabled === true || entry.group === true || entry.name !== name) {
      if (required) throw Error('Required profile registration unavailable: ' + id);
      continue;
    }
    if (entry.disabled != null && entry.disabled !== false) throw Error('Invalid activation rule: ' + id);
    if (entry.intercept != null || entry.isolate != null ||
        (entry.inject != null && (!Array.isArray(entry.inject) || !entry.inject.every(key => typeof key === 'string')))) {
      throw Error('Unsupported service bindings: ' + id);
    }
    if (entry.config != null && (Array.isArray(entry.config) || typeof entry.config !== 'object')) {
      throw Error('Invalid profile configuration: ' + id);
    }
    const config = { ...entry.config, ...overrides };
    if (containsExpression(config)) {
      throw Error('Unsupported profile expression: ' + id);
    }
    selected.push({ id, name, config, ...(entry.inject && { inject: entry.inject }) });
    if (provides) enabled.add(provides);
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

// Verify the complete lease before mutating Loader. Never satisfy a missing
// dependency from another caller's registrations, even on a warm runtime.
async function verifyBindings(selected, grants, imports, services, extensions) {
  const available = new Set(imports);
  const bindings = new Map(grants.map(row => [row.id, row]));
  for (const entry of selected) {
    const extension = extensions.some(row => row.id === entry.id && row.name === entry.name);
    const module = await import(extension ? entry.name : locked(entry.name.slice('@deepseek-ai/'.length)));
    const inject = (module.default ?? module).inject ?? [];
    if (!Array.isArray(inject)) throw Error('Unsupported injection declaration: ' + entry.id);
    for (const key of [...inject, ...(entry.inject ?? [])]) {
      if (!available.has(key)) throw Error('Unbound service for ' + entry.id + ': ' + key);
    }
    if (extension) {
      if (!inject.some(key => services.includes(key))) throw Error('Extension lacks a granted target');
      continue;
    }
    const key = bindings.get(entry.id).provides;
    if (!key) continue;
    if (available.has(key)) throw Error('Duplicate service owner: ' + key);
    available.add(key);
  }
  for (const key of services) {
    if (!available.has(key) || imports.includes(key)) throw Error('Missing service binding: ' + key);
  }
  return available;
}

async function checkRoster(entries, grants, roster) {
  if (grants.some(row => row.scoped) &&
      !isDeepStrictEqual(await scopedBindings(entries, grants), roster)) {
    throw Error('Preset bindings changed');
  }
}

async function validateOwner(owner) {
  if (owner.expired) throw Error('Expired profile registration');
  try {
    const entries = inspectComposition(owner.location).entries;
    await checkRoster(entries, owner.grants, owner.roster);
    const current = selectEntries(entries, owner.grants, owner.roster);
    current.push(...extensionRows(entries, owner.extensions));
    if (!isDeepStrictEqual(current, owner.selected)) throw Error('Desktop profile changed');
  } catch (error) {
    owner.expired = true;
    throw error;
  }
  if (owner.expired) throw Error('Expired profile registration');
}

async function acquireProfile({ token, grants, services, imports, roster, extensions = [] }, signal, provide) {
  if (profileUsers.has(token)) throw Error('Duplicate profile owner');
  if (!!provide !== !!imports.length) throw Error('Missing Core service channel');
  const location = await profileLocation('desktop');
  const composition = inspectComposition(location);
  await checkRoster(composition.entries, grants, roster);
  const selected = selectEntries(composition.entries, grants, roster);
  selected.push(...extensionRows(composition.entries, extensions));
  const available = await verifyBindings(selected, grants, imports, services, extensions);
  signal.throwIfAborted();
  await (loaderReady ??= prepareLoader(location, composition));
  const ids = [];
  const owner = { ids, grants, selected, extensions, location, services, roster, pending: new Set() };
  let bridge;
  try {
    if (provide) {
      if ([...profileUsers.values()].some(owner => owner.bridge)) throw Error('Core subscription already active');
      bridge = await root.plugin({ name: 'core-services', apply: ctx => provide(ctx, async id => {
        signal.throwIfAborted();
        await validateOwner(owner);
        const preset = id ?? roster.preferred;
        if (!roster.presets.includes(preset)) throw Error('Unavailable preset: ' + preset);
        return { id: preset };
      }) });
      for (const key of imports) {
        if (!root.get(key)) throw Error('Missing Core service: ' + key);
      }
    }
    for (const entry of selected) {
      signal.throwIfAborted();
      const existing = activeEntries.get(entry.id);
      if (existing) {
        if (!isDeepStrictEqual(existing.entry, entry)) throw Error('Profile registration changed: ' + entry.id);
        existing.users++;
      } else {
        await root.loader.create(structuredClone(entry));
        activeEntries.set(entry.id, { users: 1, entry });
      }
      ids.push(entry.id);
    }
    await root.loader.await();
    signal.throwIfAborted();
    const active = new Set([...root.loader.entries()]
      .filter(entry => entry.fiber?.uid != null).map(entry => entry.options.id));
    for (const id of ids) {
      if (!active.has(id)) throw Error('Inactive Cordis registration: ' + id);
    }
    for (const name of available) {
      if (!root.get(name)) throw Error('Required Cordis service unavailable: ' + name);
    }
    owner.bridge = bridge;
    profileUsers.set(token, owner);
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
  const task = validateOwner(owner).then(() => run(owner));
  owner.pending.add(task);
  return task.finally(() => owner.pending.delete(task));
}
