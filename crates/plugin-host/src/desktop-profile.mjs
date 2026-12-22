import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isDeepStrictEqual } from 'node:util';

// Only the Rust selection crosses the activation boundary. Never hand the
// desktop root include, executable expressions or ungranted URLs to a plugin.
const profileUsers = new Map();
let graphTail = Promise.resolve();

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

// Only opaque execution handles persist between calls. Core selects inputs,
// orders mounting, and determines which handles end with each lease.
const executions = new Map();
const profileEvents = Object.create(null);

async function disposeExecutions(ids) {
  let failure;
  for (const id of ids) {
    const handle = executions.get(id);
    executions.delete(id);
    try { await handle?.dispose(); } catch (error) { failure ??= error; }
  }
  if (failure) throw failure;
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
  const config = registry[0].config;
  if (config != null && (typeof config !== 'object' || Array.isArray(config))
      || config?.default != null && (typeof config.default !== 'string' || !config.default)
      || config?.selectedDefault != null && (typeof config.selectedDefault !== 'string' || !config.selectedDefault)) {
    throw Error('Invalid default preset');
  }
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
  const preferred = config?.selectedDefault ?? config?.default ?? presets.keys().next().value;
  if (typeof preferred !== 'string') throw Error('Invalid default preset');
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
  return selectEntries(entries, grants, undefined, true);
}

function selectEntries(entries, grants, roster, allowStockOfficeKit = false) {
  const byId = new Map(entries.map(entry => [entry.id, entry]));
  if (byId.size !== entries.length) throw Error('Duplicate Desktop registration');
  const selected = [];
  const enabled = new Set();
  for (const { id, name, required, overrides, scoped, provides, symbol, callback, extends: target } of grants) {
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
    const stockOfficeKit = allowStockOfficeKit && id === 'office-kit' && name === '@deepseek-ai/dsh-office-kit'
      && isDeepStrictEqual(config, { outputDirectory: { __jsExpr: "dshHomePath('office-kit', 'outputs')" } });
    if (containsExpression(config) && !stockOfficeKit) {
      throw Error('Unsupported profile expression: ' + id);
    }
    selected.push({ id, name, config, ...(symbol && { symbol }), ...(callback && { callback }), ...(entry.inject && { inject: entry.inject }) });
    if (provides) enabled.add(provides);
  }
  return selected;
}

// Report metadata only. Core checks the package, injection order and grant
// against this lease, including on a warm executor. Never send configuration
// secrets to the registration table.
async function declarations(selected, extensions, plugins) {
  const rows = [];
  for (const entry of selected) {
    const extension = extensions.find(row => row.id === entry.id && row.name === entry.name);
    // The executor can outlive a registration. Key ESM instances by the
    // authorized bytes so a re-enabled entry cannot reuse the prior version.
    const stateOnly = entry.id === 'session-data-persisted' && !extension;
    const module = await import(extension ? entry.name + '?sha256=' + extension.digest
      : locked(stateOnly ? 'dsh-session-data' : entry.name.slice('@deepseek-ai/'.length)));
    // The selected export comes from the Core grant, never the profile.
    // Controller modules can export several independent services.
    // Only the state-definition registry is needed for prompt projections.
    // Never install the persisted implementation or give it a storage handle.
    const plugin = stateOnly
      ? module.SessionDataService
      : entry.symbol ? module[entry.symbol] : module.default ?? module;
    if (!plugin) throw Error('Missing registered export: ' + entry.id);
    plugins.set(entry.id, plugin);
    const inject = plugin.inject ?? [];
    if (!Array.isArray(inject)) throw Error('Unsupported injection declaration: ' + entry.id);
    rows.push({ id: entry.id, name: entry.name, inject: [...inject, ...(entry.inject ?? [])],
      digest: contentHash('sha256').update(JSON.stringify([entry, extension?.digest])).digest('hex') });
  }
  return rows;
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
    if (owner.projection && !isDeepStrictEqual(entries, owner.projection.entries)) throw Error('Changed loader projection');
    await checkRoster(entries, owner.grants, owner.roster);
    const current = selectEntries(projectedEntries(entries, owner.projection), owner.grants, owner.roster);
    current.push(...extensionRows(entries, owner.extensions));
    if (!isDeepStrictEqual(current, owner.selected)) throw Error('Desktop profile changed');
  } catch (error) {
    owner.expired = true;
    throw error;
  }
  if (owner.expired) throw Error('Expired profile registration');
}

function exportedService(id, key) {
  const value = executions.get(id)?.outputs.get(key);
  if (value == null) throw Error('Missing registered service: ' + key);
  return value;
}

async function acquireProfile({ token, grants, services, imports, roster, projection, sessionScope, extensions = [] }, signal, callHost, provide) {
  if (profileUsers.has(token)) throw Error('Duplicate profile owner');
  if (!!provide !== !!imports.length) throw Error('Missing Core service channel');
  const location = await profileLocation('desktop');
  const composition = inspectComposition(location);
  await checkRoster(composition.entries, grants, roster);
  const rows = projectedEntries(composition.entries, projection);
  const selected = selectEntries(rows, grants, roster);
  selected.push(...extensionRows(composition.entries, extensions));
  if (projection && selected.some(row => row.inject != null)) throw Error('Unexpected inventory dependencies');
  const plugins = new Map();
  const { mount, verify, bindings } = await callHost('profile/bind', await declarations(selected, extensions, plugins));
  signal.throwIfAborted();
  const environment = await import(locked('dsh-launch-environment'));
  const base = new Map([['profileContext', composition.profileContext],
    [environment.DSH_LAUNCH_ENVIRONMENT_KEY, environment.createLaunchEnvironmentSnapshot([])]]);
  const inputs = new Map();
  const events = projection || sessionScope ? Object.create(null) : profileEvents;
  const scope = sessionScope && sessionProjection(inputs);
  const frame = callFrame(inputs, events, scope?.invocation);
  const owner = { ids: selected.map(item => item.id), grants, selected, extensions, location, services, roster,
    scope, pending: new Set(), callbacks: new Map(), frame, ctx: frame.ctx, bridge: !!provide, expired: true };
  profileUsers.set(token, owner);
  if (projection) {
    owner.projection = projectLoader(owner, composition, rows, projection);
    for (const [key, value] of owner.projection.inputs) inputs.set(key, value);
  }
  if (provide) {
    provide(frame.ctx, async id => {
      signal.throwIfAborted();
      await validateOwner(owner);
      const preset = id ?? roster.preferred;
      if (!roster.presets.includes(preset)) throw Error('Unavailable preset: ' + preset);
      return { id: preset };
    });
  }
  for (const entry of selected) {
    signal.throwIfAborted();
    if (mount.includes(entry.id)) {
      const { providers, native } = bindings[entry.id];
      const deps = projection || bindings[entry.id].local ? new Map() : new Map(base);
      for (const name of native) deps.set(name, projection || scope ? inputs.get(name) : frame.outputs.get(name));
      for (const [key, id] of Object.entries(providers)) {
        deps.set(key, exportedService(id, key));
      }
      const handle = callFrame(deps, events, scope?.invocation);
      if (entry.callback) {
        handle.callback = callbackEndpoint(handle.ctx, entry.callback);
        deps.set('webServer', handle.callback.service);
      }
      executions.set(entry.id, handle);
      handle.fiber = await handle.run(plugins.get(entry.id), entry);
    }
    const key = bindings[entry.id].export;
    if (key != null) {
      const value = exportedService(entry.id, key);
      if (inputs.has(key) || frame.outputs.has(key)) throw Error('Duplicate service: ' + key);
      inputs.set(key, value);
      if (entry.callback) owner.callbacks.set(key, executions.get(entry.id).callback);
    }
  }
  signal.throwIfAborted();
  for (const name of verify) {
    if (!frame.ctx.get(name)) throw Error('Required service unavailable: ' + name);
  }
  await callHost('profile/mounted', null);
  owner.expired = false;
  return owner.ids;
}

async function releaseProfile(token, callHost) {
  const owner = profileUsers.get(token);
  profileUsers.delete(token);
  if (owner) await Promise.allSettled(owner.pending);
  try {
    const unload = await callHost('profile/unmount', null);
    await disposeExecutions(unload);
  } finally {
    try { await owner?.frame.dispose(); } finally { owner?.cleanup?.(); }
  }
}

function withProfile(token, run) {
  const owner = profileUsers.get(token);
  if (!owner || owner.expired) throw Error('Expired profile registration');
  const task = validateOwner(owner).then(() => run(owner));
  owner.pending.add(task);
  return task.finally(() => owner.pending.delete(task));
}
