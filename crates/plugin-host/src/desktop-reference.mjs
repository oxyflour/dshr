const searches = new Map();
async function fileSearch(operation, { id, directory, config, query }, signal) {
  if (operation === 'files/close') {
    searches.get(id)?.dispose();
    searches.delete(id);
    return;
  }
  if (typeof query !== 'string') throw Error('Invalid reference query');
  const files = await import(moduleUrl('dsh-file-reference-local'));
  signal.throwIfAborted();
  let search = searches.get(id);
  if (!search) {
    search = new files.WorkspaceFileSearch(directory, {
      maxResults: files.DEFAULT_FILE_SEARCH_MAX_RESULTS,
      maxEntries: files.DEFAULT_FILE_SEARCH_MAX_ENTRIES,
      excludedDirectories: files.DEFAULT_FILE_SEARCH_EXCLUDED_DIRECTORIES,
      ...config,
    });
    searches.set(id, search);
  }
  return search.list(query, signal);
}
