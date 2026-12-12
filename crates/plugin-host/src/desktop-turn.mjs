// The profile supplies data, never a module path. Only Rust's pinned schema
// sources may be imported. No constructors, plugin apply hooks or app boot.
function turnEnabled(value) {
  if (value == null || typeof value === 'boolean') return !value;
  if (Object.keys(value).length === 1) {
    switch (value.__jsExpr) {
      case "process.platform !== 'win32'": return process.platform === 'win32';
      case "process.platform === 'win32'": return process.platform !== 'win32';
      case "ctx.get('profileContext')?.name !== 'desktop' || !process.env.DSH_PRIMARY_RUNTIME":
        return existsSync(join(process.execPath, '..', 'resources', 'runtime', 'primary-runtime'));
    }
  }
  throw Error('Unsupported activation condition');
}

function turnRows(entries, contracts, local) {
  const rows = new Map();
  const isolated = new Set(['workflowEngine', 'terminals', 'compaction', 'toolResultPruner', 'planMode']);
  function collect(list, restricted = false) {
    for (const row of list) {
      if (!row.group && !Object.hasOwn(contracts, row.id)) continue;
      if (!turnEnabled(row.disabled)) continue;
      if (row.group) {
        const invalid = row.isolate != null && (!local || typeof row.isolate !== 'object' ||
          !Object.entries(row.isolate).every(([key, value]) => isolated.has(key) && value === true));
        collect(row.config, restricted || invalid || row.inject != null || row.intercept != null);
        continue;
      }
      const rule = contracts[row.id];
      if (row.name !== rule.name) throw Error('Unexpected turn registration: ' + row.id);
      if (restricted || row.intercept != null || row.isolate != null || rows.has(row.id) ||
          local && rule.fields?.includes('core')) throw Error('Ambiguous turn registration: ' + row.id);
      if (row.inject != null && (!Array.isArray(row.inject) || !row.inject.every(key => typeof key === 'string'))) {
        throw Error('Invalid injection: ' + row.id);
      }
      rows.set(row.id, row);
    }
  }
  collect(entries);
  return rows;
}

async function inspectTurn({ preset, locked: pinned, contracts }) {
  const location = await profileLocation('desktop');
  const { entries } = inspectComposition(location);
  const { preferred, presets } = await presetDefinitions(entries);
  const selected = preset ?? (pinned ? undefined : preferred);
  if (selected != null && !presets.has(selected)) throw Error('Unavailable preset: ' + selected);
  const globals = turnRows(entries, contracts, false);
  const local = turnRows(presets.get(selected) ?? [], contracts, true);
  const rows = await Promise.all([...new Map([...globals, ...local])].map(async ([id, row]) => {
    const { name, fields = [] } = contracts[id];
    const config = row.config ?? null;
    const result = { id, inject: row.inject ?? [], scoped: local.has(id), config: {} };
    if (fields.includes('core')) return result;
    if (fields.includes('presence')) {
      result.config.configured = config !== null && !isDeepStrictEqual(config, {});
      return result;
    }
    if (config != null && (typeof config !== 'object' || Array.isArray(config))) throw Error('Invalid config: ' + id);
    if (fields.length && containsExpression(config) && !fields.includes('literal')) throw Error('Dynamic turn config: ' + id);
    const pkg = name.split('/').slice(0, 2).join('/');
    if (require(pkg + '/package.json').version !== dsh) throw Error('Unexpected package: ' + name);
    const module = await import(pathToFileURL(require.resolve(name)));
    const plugin = module.default ?? module;
    if (plugin.inject != null && !Array.isArray(plugin.inject)) throw Error('Unsupported injection: ' + id);
    result.inject = [...result.inject, ...(plugin.inject ?? [])];
    if (fields.includes('literal') || fields.includes('raw')) result.raw = config;
    const keys = fields.filter(field => field !== 'raw' && field !== 'literal');
    if (keys.length) {
      const resolved = plugin.Config(structuredClone(config ?? {}));
      for (const key of keys) {
        const field = resolved[key === 'serversEnabled' ? 'servers' : key];
        const value = typeof field?.get === 'function' ? field.get() : field;
        if (key === 'serversEnabled') {
          result.config[key] = Object.values(value).some(server => server.enabled !== false);
        } else if (value !== undefined) result.config[key] = value;
      }
    }
    return result;
  }));
  if (!isDeepStrictEqual(entries, inspectComposition(location).entries)) throw Error('Turn profile changed');
  return { selected: selected ?? null, rows };
}
