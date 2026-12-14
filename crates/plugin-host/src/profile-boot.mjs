async function bootProfile(location, args, suppressed, verifyHost) {
  const { boot, root } = location;
  const cmdline = await import(locked('dsh-cmdline'));
  const { profile, profileContext, entries } = composeProfile(location, args);
  const patches = [...boot.readProfilePatches('dsh', profileContext, profile)];
  for (const entry of entries) {
    if (suppressed.has(entry.name)) patches.push({ id: entry.id, disabled: true });
  }
  const resolution = await boot.createRuntimeResolution({ installAnchor, profile });
  const readyListeners = new Set();
  let started = false;
  const context = await boot.boot('dsh', root, patches, async host => {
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
