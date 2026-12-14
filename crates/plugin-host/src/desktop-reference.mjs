const searches = new Map();
async function fileSearch(operation, { id, directory, config, query }, signal) {
  if (operation === 'files/close') {
    const previous = searches.get(id);
    searches.delete(id);
    await previous?.dispose();
    return;
  }
  if (typeof query !== 'string') throw Error('Invalid reference query');
  const files = await import(moduleUrl('dsh-file-reference-local'));
  signal.throwIfAborted();
  let search = searches.get(id);
  if (!search) {
    search = currentDesktop ? referenceScope(files, directory, config) : new files.WorkspaceFileSearch(directory, {
      maxResults: files.DEFAULT_FILE_SEARCH_MAX_RESULTS,
      maxEntries: files.DEFAULT_FILE_SEARCH_MAX_ENTRIES,
      excludedDirectories: files.DEFAULT_FILE_SEARCH_EXCLUDED_DIRECTORIES,
      ...config,
    });
    searches.set(id, search);
  }
  return search.list(query, signal);
}

// The 0.3 package exports only the public reference service. Its cache key
// identifies this Core-owned directory lease. No live agents enter this scope.
function referenceScope(files, directory, config) {
  const key = Object.freeze({});
  const frame = callFrame(new Map([
    ['agents', { list: () => [], get: () => undefined }],
    ['workingDirectory', { ensure: (owner, signal) => {
      signal.throwIfAborted();
      if (owner !== key) throw Error('Foreign reference scope');
      return directory;
    } }],
  ]));
  const ready = Promise.resolve(frame.ctx.plugin(files.LocalFileReferenceService, config));
  return {
    async list(query, signal) {
      await ready;
      signal.throwIfAborted();
      return frame.ctx.fileReferences.list(key, query, signal);
    },
    async dispose() {
      try { await ready; } finally { await frame.dispose(); }
    },
  };
}
