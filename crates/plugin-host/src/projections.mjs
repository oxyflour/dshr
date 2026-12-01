// Mount the released projection definitions used for detached reads.
export async function mountSessionProjections(context, load) {
  const registry = await load('dsh-session-projection');
  await context.plugin(registry.default);
  const title = await load('dsh-session-title');
  await context.sessionProjections.register(title.titleProjectionDefinition);
  for (const [name, config] of [
    ['dsh-fs-local', { cwd: process.cwd() }],
    ['dsh-system-prompt', { personaPrefix: '' }],
    ['dsh-working-directory', { defaultDirectory: process.cwd() }],
    ['dsh-tools'],
    ['dsh-tool-todo', { allowParallelInProgress: true }],
  ]) {
    const plugin = await load(name);
    await context.plugin(plugin.default ?? plugin, config);
  }
  return context.sessionProjections;
}
