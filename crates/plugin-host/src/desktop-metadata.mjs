function profileDisabled(row, conditions) {
  const rule = row.disabled;
  if (rule == null || typeof rule === 'boolean') return rule === true;
  if (typeof rule.__jsExpr === 'string' && Object.hasOwn(conditions, rule.__jsExpr)
      && Object.keys(rule).length === 1) return conditions[rule.__jsExpr];
  throw Error('Unsupported activation rule: ' + row.id);
}

function projectedEntries(entries, projection) {
  if (!projection) return entries;
  return entries.map(row => ({ ...row, disabled: profileDisabled(row, projection.conditions) }));
}

// Only expose entries, without discovery, loading, mutation or HMR.
function projectLoader(owner, composition, rows, { conditions, activation, bundle, runtime, stage }) {
  const { boot, dir } = owner.location;
  const { entries, profileContext } = composition;
  const parent = { tree: { ctx: { baseUrl: pathToFileURL(installAnchor).href, fiber: { entry: { id: 'include' } } } } };
  const snapshot = rows.map(options => {
    const fiber = executions.get(options.id)?.fiber;
    return { id: 'include:' + options.id, options, parent, disabled: options.disabled,
      fiber: fiber?.entry?.options.name === options.name ? { state: fiber.state } : undefined };
  });
  const edit = activation != null;
  if (stage) {
    if (edit || bundle || !runtime) throw Error('Invalid package transaction');
    boot.initProfile(stage, profileContext.startedBundles);
    profileContext.dir = stage;
    profileContext.patchPath = join(stage, boot.PROFILE_PATCH_FILENAME);
  } else if (edit || bundle || (owner.services.includes('pluginManager') && !existsSync(join(dir, 'package.json')))) {
    const scratch = mkdtempSync(join(tmpdir(), 'dshr-inventory-'));
    owner.cleanup = () => rmSync(scratch, { recursive: true, force: true });
    boot.initProfile(scratch, profileContext.startedBundles);
    profileContext.dir = scratch;
    if (bundle) {
      const fs = require('node:fs');
      const manifest = join(scratch, 'package.json');
      if (existsSync(join(dir, 'package.json'))) fs.copyFileSync(join(dir, 'package.json'), manifest);
      profileContext.patchPath = join(scratch, boot.PROFILE_PATCH_FILENAME);
      if (existsSync(join(dir, boot.PROFILE_PATCH_FILENAME))) {
        fs.copyFileSync(join(dir, boot.PROFILE_PATCH_FILENAME), profileContext.patchPath);
      }
    }
    if (edit) {
      // Only the private copy receives a write. The package owns YAML
      // formatting and default elision. Core validates and publishes it.
      profileContext.patchPath = join(scratch, boot.PROFILE_PATCH_FILENAME);
      require('node:fs').writeFileSync(profileContext.patchPath, activation || '[]\n');
    }
  }
  if (runtime) {
    profileContext.packageManager = globalThis.__dshrEmbeddedNodeWorker
      ? {
          command: process.execPath,
          args: ['--internal-node-worker', runtime.pnpm],
          env: {
            DSH_DESKTOP_NODE_EXECUTABLE: process.execPath,
            PATH: runtime.bin + require('node:path').delimiter + (process.env.PATH ?? ''),
          },
        }
      : {
          command: process.execPath,
          args: ['--expose-internals', runtime.pnpm],
          env: {
            ELECTRON_RUN_AS_NODE: '1',
            DSH_DESKTOP_NODE_EXECUTABLE: process.execPath,
            PATH: runtime.bin + require('node:path').delimiter + (process.env.PATH ?? ''),
          },
        };
  }
  const inputs = new Map([
    ['profileContext', profileContext],
    ['loader', Object.freeze({ entries: () => snapshot.values() })],
    ['pluginPackages', { metaOf: boot.readPluginMeta }],
  ]);
  return { inputs, snapshot, profileContext, conditions, entries, edit, bundle };
}

// Preset declarations are inspected before activation. Do not fabricate fiber
// states, evaluate profile expressions or copy plugin configuration to the UI.
async function declaredCompositions(entries, boot) {
  const { preferred, presets } = await presetDefinitions(entries);
  const display = new Map(entries.filter(entry => entry.name === '@deepseek-ai/dsh-agent-preset'
    && entry.disabled !== true).map(entry => [entry.config.id, entry.config]));
  function flatten(children, ancestor = true) {
    return children.flatMap(row => {
      const enabled = !ancestor || row.disabled === true ? false
        : ancestor === 'conditional' || row.disabled?.__jsExpr != null ? 'conditional' : true;
      if (row.group) return flatten(row.config, enabled);
      const meta = /^@deepseek-ai\/dsh-[a-z0-9-]+$/.test(row.name)
        ? boot.readPluginMeta(row.name, pathToFileURL(installAnchor).href) : undefined;
      return [{ entryId: row.id || null, moduleName: row.name, enabled, meta, fiberPhase: null }];
    });
  }
  return [...presets].map(([id, children]) => {
    const { name, description } = display.get(id);
    return { id, name, description, isDefault: id === preferred, rows: flatten(children) };
  });
}

async function readProfileMetadata(owner, { service, queries, activation, bundle, detail }) {
  if (!owner.projection || !!activation !== owner.projection.edit || !!bundle !== owner.projection.bundle) {
    throw Error('Unexpected profile operation');
  }
  const { boot } = owner.location;
  const { snapshot, profileContext, conditions } = owner.projection;
  if (detail) {
    const { name, language, image } = detail;
    const result = await callRemote(owner, { service, method: 'readBundleDetail', params: [name, language] });
    if (!image || !result.ok || result.value.status !== 'found') return result;
    // Resolve only package assets from the original document in memory.
    const { path, markdown } = result.value;
    if (!markdown.includes(image)) throw Error('Unlisted document asset');
    const query = new URLSearchParams({ bundle: name, document: path, path: image });
    const response = await owner.ctx.get(service).serveDetailFile({ url: 'dshr:detail?' + query });
    if (!response.ok) return null;
    return Buffer.from(await response.arrayBuffer()).toString('base64');
  }
  if (activation) {
    const { id, enabled } = activation;
    const row = snapshot.find(item => item.id === id);
    if (!row || row.options.name !== activation.name) throw Error('Changed activation target');
    const result = await callRemote(owner, { service, method: 'setPluginEnabled', params: [id, enabled] });
    if (!result.ok || result.value.application === 'failed') return { result };
    const after = boot.composeEntries([boot.readProfilePatches('dsh', profileContext)]);
    const target = after.find(item => item.id === row.options.id);
    if (target?.name !== row.options.name || profileDisabled(target, conditions) === enabled) {
      throw Error('Overridden activation');
    }
    return { result, patch: readExtension(profileContext.patchPath, 'utf8') };
  }
  if (bundle) {
    const result = await callRemote(owner, { service, method: 'setBundleEnabled', params: [bundle.name, bundle.enabled] });
    const manifest = JSON.parse(readExtension(join(profileContext.dir, 'package.json'), 'utf8'));
    return { result, selection: manifest.dsh.profile.bundles };
  }
  const results = { selection: profileContext.startedBundles };
  for (const [key, method] of Object.entries(queries)) {
    const result = await callRemote(owner, { service, method, params: [] });
    if (!result.ok) throw Error(result.error.message);
    results[key] = result.value;
  }
  if (service === 'pluginInventory') {
    results.inventory.agentPresets = await declaredCompositions(owner.projection.entries, boot);
  }
  return results;
}
