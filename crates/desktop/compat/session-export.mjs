import { AsyncLocalStorage } from 'node:async_hooks';

const exportRoutes = new Set(['/api/session.export', '/api/session.markdown']);

// The installed exporter still owns its routes, Markdown formatter and ZIP writer.
// Only its reads see a pinned view of the Rust journal instead of the startup seed.
export function mountSessionExport(ctx, sessionId, journal, synchronize, lifetime) {
  const requestView = new AsyncLocalStorage();
  const persistence = ctx.sessionPersistence;
  const { open, list, stat } = persistence;
  const metadata = ({ header, cursor }) => ({ header, eventCount: cursor + 1, formatStatus: 'current' });

  async function openExportLog(id, access, options) {
    const view = requestView.getStore()?.get(id);
    if (!view || access !== 'read') return open.call(this, id, access, options);
    options?.signal?.throwIfAborted();
    const close = async () => {};
    return {
      id, access, header: view.header, inheritedEventCount: view.inheritedEventCount,
      async read(offset = 0, length, options) {
        options?.signal?.throwIfAborted();
        return { eventState: 'shared-frozen', events: view.events.slice(offset, length === undefined ? undefined : offset + length) };
      },
      close,
      [Symbol.asyncDispose]: close,
    };
  }

  async function listExportLogs(options) {
    const view = requestView.getStore();
    if (!view) return list.call(this, options);
    options?.signal?.throwIfAborted();
    return Array.from(view.values(), metadata);
  }

  async function statExportLog(id, options) {
    const view = requestView.getStore()?.get(id);
    if (!view) return stat.call(this, id, options);
    options?.signal?.throwIfAborted();
    return metadata(view);
  }

  persistence.open = openExportLog;
  persistence.list = listExportLogs;
  persistence.stat = statExportLog;

  const removeRoute = ctx.on('connection/request', async (request, response, next) => {
    if (request.method !== 'GET' && request.method !== 'HEAD') return next();
    if (!request.url?.startsWith('/api/session.')) return next();
    const { pathname, searchParams } = new URL(request.url, 'http://127.0.0.1');
    if (!exportRoutes.has(pathname)) return next();
    const id = searchParams.get('sessionId');
    if (!id) return next();
    const abort = new AbortController();
    const disconnected = () => abort.abort();
    const signal = AbortSignal.any([lifetime, abort.signal]);
    response.once('close', disconnected);
    let view;
    try {
      if (await synchronize(sessionId, signal) !== true) {
        if (!signal.aborted) response.writeHead(503).end('session export is unavailable');
        return;
      }
      view = await journal.exportView(id, signal);
      if (!view) return response.writeHead(404).end('session not found');
      return await requestView.run(view, next);
    } finally {
      response.off('close', disconnected);
      if (view) for (const log of view.values()) log[Symbol.dispose]();
    }
  });

  return () => {
    removeRoute();
    if (persistence.open === openExportLog) persistence.open = open;
    if (persistence.list === listExportLogs) persistence.list = list;
    if (persistence.stat === statExportLog) persistence.stat = stat;
  };
}
