function profileDisabled(row, conditions) {
  const rule = row.disabled;
  if (rule == null || typeof rule === 'boolean') return rule === true;
  if (typeof rule.__jsExpr === 'string' && Object.hasOwn(conditions, rule.__jsExpr)
      && Object.keys(rule).length === 1) return conditions[rule.__jsExpr];
  throw Error('Unsupported activation rule: ' + row.id);
}

// Only expose entries, without discovery, loading, mutation or HMR.
async function readProfileMetadata({ grant, conditions, service, queries, activation }) {
  const location = await profileLocation('desktop');
  const { boot, dir } = location;
  const { entries, profileContext } = inspectComposition(location);
  const rows = entries.map(row => ({ ...row, disabled: profileDisabled(row, conditions) }));
  const [entry] = selectEntries(rows, [grant]);
  if (entry.inject != null) throw Error('Unexpected inventory dependencies');
  const parent = { tree: { ctx: { baseUrl: pathToFileURL(installAnchor).href, fiber: { entry: { id: 'include' } } } } };
  const snapshot = rows.map(options => {
    const fiber = executions.get(options.id)?.fiber;
    return { id: 'include:' + options.id, options, parent, disabled: options.disabled,
      fiber: fiber?.entry?.options.name === options.name ? { state: fiber.state } : undefined };
  });
  let scratch;
  try {
    if (activation || !existsSync(join(dir, 'package.json'))) {
      scratch = mkdtempSync(join(tmpdir(), 'dshr-inventory-'));
      boot.initProfile(scratch, profileContext.startedBundles);
      profileContext.dir = scratch;
      if (activation) {
        // Only the private copy receives a write. The package owns YAML
        // formatting and default elision. Core validates and publishes it.
        profileContext.patchPath = join(scratch, boot.PROFILE_PATCH_FILENAME);
        require('node:fs').writeFileSync(profileContext.patchPath, activation.source || '[]\n');
      }
    }
    const frame = callFrame(new Map([
      ['profileContext', profileContext],
      ['loader', Object.freeze({ entries: () => snapshot.values() })],
      ['pluginPackages', { metaOf: boot.readPluginMeta }],
    ]));
    try {
      const plugin = await import(locked(entry.name.slice('@deepseek-ai/'.length)));
      await frame.run(plugin.default, entry);
      const owner = { ctx: frame.ctx, services: [service] };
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
      const results = Object.create(null);
      for (const [key, method] of Object.entries(queries)) {
        const result = await callRemote(owner, { service, method, params: [] });
        if (!result.ok) throw Error(result.error.message);
        results[key] = result.value;
      }
      return results;
    } finally {
      await frame.dispose();
    }
  } finally {
    if (scratch) rmSync(scratch, { recursive: true, force: true });
  }
}
