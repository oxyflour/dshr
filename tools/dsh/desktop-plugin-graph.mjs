import assert from 'node:assert/strict';

export function desktopBootEntries(html) {
  const boot = /globalThis\["__DSH_BOOT__"\]\s*=\s*([^<]+)<\/script>/.exec(html);
  assert.ok(boot, 'official client boot graph must be present');
  return JSON.parse(boot[1]).entries;
}

// Record the running Loader and browser boot list without local paths, credentials or session data.
export async function desktopPluginGraph(html, rpc) {
  const client = desktopBootEntries(html).map(({ id }) => id).sort();
  assert.equal(new Set(client).size, client.length);

  const [plugins, bundles] = await Promise.all([rpc('pluginManager/listPlugins', {}), rpc('pluginManager/listBundles', {})]);
  const host = plugins.map(({ patchId, moduleName, enabled, status, readOnlyReason }) => {
    assert.equal(typeof moduleName, 'string');
    assert.equal(typeof enabled, 'boolean');
    return { patchId, moduleName: moduleName.startsWith('file:') ? 'file:' : moduleName, enabled, status, readOnlyReason };
  }).sort((a, b) => a.moduleName.localeCompare(b.moduleName) || (a.patchId ?? '').localeCompare(b.patchId ?? ''));
  const catalog = bundles.map(({ name, version, official, availability, optional, enabled, listedByDefault, installTarget, error, rows }) => ({
    name, version, official, availability, optional, enabled, listedByDefault,
    installTarget: installTarget?.version,
    error: error?.code,
    rows: rows.map(({ rowId, moduleName, entryId }) => ({ rowId, moduleName, inProfile: entryId !== undefined })),
  })).sort((a, b) => a.name.localeCompare(b.name));
  return { host, client, bundles: catalog };
}
