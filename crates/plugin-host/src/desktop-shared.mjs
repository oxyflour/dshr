await serveShared(async (operation, args, { signal, callHost }) => {
  if (operation === 'hello') return { dsh, cordis };
  if (operation === 'files/list' || operation === 'files/close') {
    return fileSearch(operation, args, signal);
  }
  if (operation === 'files/action') return fileAction(args, signal);
  if (operation === 'session/export') return exportSession(args, callHost, signal);
  throw Error('Unknown desktop Cordis operation');
}, async () => {
  for (const search of searches.values()) search.dispose();
  searches.clear();
  await root.fiber.dispose();
});
