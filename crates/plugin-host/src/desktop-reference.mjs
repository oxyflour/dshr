const files = await import(moduleUrl('dsh-file-reference-local'));
let search;
await serveExecutor(async (operation, args, _call, signal) => {
  if (operation === 'hello') {
    const config = {
      maxResults: files.DEFAULT_FILE_SEARCH_MAX_RESULTS,
      maxEntries: files.DEFAULT_FILE_SEARCH_MAX_ENTRIES,
      excludedDirectories: files.DEFAULT_FILE_SEARCH_EXCLUDED_DIRECTORIES,
      ...args.config,
    };
    search = new files.WorkspaceFileSearch(args.directory, config);
    return { dsh, cordis };
  }
  if (operation !== 'files/list' || typeof args !== 'string') throw Error('Invalid reference query');
  return search.list(args, signal);
}, async () => {
  search?.dispose();
  await root.fiber.dispose();
});
