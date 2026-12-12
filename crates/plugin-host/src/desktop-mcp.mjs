let dispatch;
let response;
let offset;
function page() {
  let end = Math.min(offset + 128 * 1024, response.length);
  if (end < response.length && /[\uD800-\uDBFF]/.test(response[end - 1])) end--;
  const part = response.slice(offset, end);
  offset = end;
  const more = offset < response.length;
  if (!more) response = undefined;
  return { part, more };
}

await serveExecutor(async (operation, args, _call, signal) => {
  if (operation === 'hello') {
    const environment = await import(moduleUrl('dsh-launch-environment'));
    root.provide(environment.DSH_LAUNCH_ENVIRONMENT_KEY, environment.createLaunchEnvironmentSnapshot([]));
    for (const { name, config } of args.plugins) {
      const plugin = await import(moduleUrl(name));
      await root.plugin(plugin.default ?? plugin, config ?? undefined);
    }
    dispatch = createMcpDispatch(root, args.root, {
      scope: moduleUrl('dsh-scope'), pipeline: moduleUrl('dsh-tools/pipeline'),
    });
    return { dsh, cordis };
  }
  if (operation === 'mcp/next') return page();
  if (operation !== 'mcp/request' || args.includeSchedule || !['catalog', 'execute'].includes(args.operation)) {
    throw Error('Invalid MCP request');
  }
  response = JSON.stringify(await dispatch(args, signal) ?? null);
  offset = 0;
  return page();
}, () => root.fiber.dispose());
