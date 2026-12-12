import { AsyncLocalStorage } from 'node:async_hooks';

const exportRoutes = new Set(['/api/session.export', '/api/session.markdown']);

// One selected Core journal. No storage root, write handles or Agent resumption.
export function projectedSessions() {
  const requestView = new AsyncLocalStorage();
  let active;
  let generation = 0;
  function check(owner, options) {
    options?.signal?.throwIfAborted();
    owner.signal.throwIfAborted();
    if (active !== owner) throw new Error('当前窗口的会话已更改。');
  }
  async function snapshot(id, options) {
    options?.signal?.throwIfAborted();
    const owner = active;
    if (!owner || owner.id !== id) return;
    const view = await owner.journal.forId(id).observe({ projectionMode: 'none', signal: options?.signal });
    try {
      check(owner, options);
      return { owner, view };
    } catch (error) {
      view[Symbol.dispose]();
      throw error;
    }
  }
  async function stat(id, options) {
    const entry = await snapshot(id, options);
    if (!entry) return;
    using view = entry.view;
    check(entry.owner, options);
    return { header: view.header, revision: entry.owner.generation + '/' + view.cursor, formatStatus: 'current' };
  }
  async function deny() { throw new Error('会话写入由 Rust Core 管理。'); }
  return {
    requestView,
    bind(id, journal, signal) {
      const owner = { id, journal, signal, generation: ++generation };
      active = owner;
      return () => { if (active === owner) active = undefined; };
    },
    service: exportReader({
      identity: Symbol('sessionPersistence'),
      name: 'core-session-projection',
      stat,
      async list(options) {
        const row = await stat(active?.id, options);
        return row ? [row] : [];
      },
      async open(id, access, options) {
        if (access !== 'read') return deny();
        const entry = await snapshot(id, options);
        if (!entry) throw new Error('当前会话不可用。');
        return readHandle(id, entry.view, options => check(entry.owner, options),
          () => entry.view[Symbol.dispose]());
      },
      create: deny, remove: deny, delete: deny,
      async flush(options) { options?.signal?.throwIfAborted(); },
    }, requestView),
  };
}

function readHandle(id, view, verify, release) {
  let closed = false;
  async function close() {
    if (!closed) release?.();
    closed = true;
  }
  return {
    id, access: 'read', header: view.header, inheritedEventCount: view.inheritedEventCount,
    async read(offset = 0, length, options) {
      if (closed) throw new Error('会话读取已关闭。');
      verify(options);
      return { eventState: 'shared-frozen', events: view.events.slice(offset, length === undefined ? undefined : offset + length) };
    },
    close,
    [Symbol.asyncDispose]: close,
  };
}

function exportReader(persistence, requestView) {
  const { open, list, stat } = persistence;
  const metadata = ({ header, cursor }) => ({ header, eventCount: cursor + 1, formatStatus: 'current' });

  async function openExportLog(id, access, options) {
    const view = requestView.getStore()?.get(id);
    if (!view || access !== 'read') return open.call(this, id, access, options);
    options?.signal?.throwIfAborted();
    return readHandle(id, view, options => options?.signal?.throwIfAborted());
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

  return { ...persistence, open: openExportLog, list: listExportLogs, stat: statExportLog };
}

export function mountSessionExport(ctx, sessionId, journal, synchronize, lifetime, projection) {
  const requestView = projection?.requestView ?? new AsyncLocalStorage();
  const restore = projection ? undefined : mountComparisonReader(ctx.sessionPersistence, requestView);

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
    restore?.();
  };
}

// Only the independent comparison fixture has an upstream writable store.
function mountComparisonReader(persistence, requestView) {
  const original = { open: persistence.open, list: persistence.list, stat: persistence.stat };
  const reader = exportReader(original, requestView);
  Object.assign(persistence, reader);
  return () => {
    for (const key of Object.keys(original)) {
      if (persistence[key] === reader[key]) persistence[key] = original[key];
    }
  };
}
