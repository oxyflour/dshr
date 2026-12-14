// Interpret only Config declarations. Never instantiate the packages whose
// schemas are being inspected. The Core grant, not a patch, selects imports.
async function settingsForm(row) {
  const module = await import(locked(row.name.slice('@deepseek-ai/'.length)));
  const Config = module.Config ?? module.default?.Config;
  if (Config?.type !== 'object') throw Error('Missing settings schema: ' + row.id);
  const { default: Schema } = await import(locked('schemastery', currentDesktop ? '3.20.0' : '3.19.0'));
  const { isVolatile } = await import(locked('cosmokit', currentDesktop ? '1.10.0' : '1.9.0'));
  const { redactSecrets } = await import(locked('dsh-settings'));
  const fields = Object.entries(Config.dict).filter(([, field]) => field.meta.volatile);
  const form = Schema.object(Object.fromEntries(fields));
  function unwrap(value) {
    if (isVolatile(value)) return unwrap(value.get());
    if (Array.isArray(value)) return value.map(unwrap);
    if (value && typeof value === 'object') {
      return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, unwrap(v)]));
    }
    return value;
  }
  function project(config, resolve) {
    let data;
    try { data = resolve ? unwrap(Config(structuredClone(config))) : config; }
    catch { throw Error('Invalid settings for ' + row.id); }
    const values = fields.flatMap(([key]) => Object.hasOwn(data, key) ? [[key, data[key]]] : []);
    return redactSecrets(form, Object.fromEntries(values));
  }
  // Schema defaults may themselves contain secret fields. Never expose
  // reference examples or mutate the package's cached Config.
  function schema() {
    const copy = new Schema(form.toJSON());
    const seen = new Set();
    function clean(node) {
      if (seen.has(node)) return;
      seen.add(node);
      const meta = node.meta;
      delete meta.volatile;
      delete meta.examples;
      if (meta.role === 'secret') {
        delete meta.default;
        delete meta.required;
      } else if (meta.default !== undefined) {
        meta.default = redactSecrets(node, meta.default).value;
      }
      for (const child of Object.values(node.dict ?? {})) clean(child);
      if (node.inner) clean(node.inner);
      for (const child of node.list ?? []) clean(child);
    }
    clean(copy);
    return copy.toJSON();
  }
  return { schema, project, accepts: key => Object.hasOwn(form.dict, key) };
}

// Resolve the release's version literal without evaluating profile code.
function settingsConfig(config) {
  if (!config || typeof config !== 'object' || Array.isArray(config)) return config;
  return Object.fromEntries(Object.entries(config).map(([key, value]) =>
    [key, isDeepStrictEqual(value, { __jsExpr: 'process.env.DSH_CLIENT_VERSION' }) ? dsh : value]));
}

async function profileSettings({ grants, edit, conditions }) {
  const location = await profileLocation('desktop');
  const { entries: source, profile } = inspectComposition(location);
  const entries = projectedEntries(source, { conditions }).map(row =>
    ({ ...row, config: settingsConfig(row.config) }));
  selectEntries(entries, [
    { id: 'config-editor', name: '@deepseek-ai/dsh-config-editor', required: true },
    { id: 'settings', name: '@deepseek-ai/dsh-settings', required: true },
  ]);
  const selected = selectEntries(entries, grants);
  const target = edit && selected.find(item => item.id === edit.id && item.name === edit.name);
  if (edit && !target) throw Error('Unavailable settings entry');
  const namespaces = [];
  const layers = profile.layers.map(layer => layer.patches);
  for (const row of target ? [target] : selected) {
    const overridden = patch => patch.id === row.id && patch.insert == null && Object.hasOwn(patch, 'config');
    const user = profile.patches.findLast(overridden)?.config ?? {};
    let base = row.config;
    if (profile.patches.some(overridden)) {
      const patches = profile.patches.map(patch => {
        if (!overridden(patch)) return patch;
        const { config, ...rest } = patch;
        return rest;
      });
      base = location.boot.composeEntries([...layers, patches]).find(entry => entry.id === row.id)?.config ?? {};
    }
    base = settingsConfig(base);
    if (containsExpression(base) || containsExpression(user)) throw Error('Unsupported configuration expression');
    if (edit) return prepareSettingsChange(row, edit, base);
    const form = await settingsForm(row);
    const { value, secrets } = form.project(row.config, true);
    namespaces.push({ ns: row.id, schema: form.schema(), value, secrets,
      base: form.project(base, true).value, user: form.project(user, false).value });
  }
  return namespaces;
}
