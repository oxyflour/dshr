import * as React from 'react';
import { openInAppDigest } from './react-workspace-open.mjs';

const actionSeat = 'deliverables.file.actions';
const routeHost = 'presented-file.invalid';
const failure = () => ({ ok: false, status: 503 });

export function createPresentedFiles(host, ctx, globals) {
  const { jsx } = host;
  const anchor = React.createContext(null);
  let request = 0;
  const pending = new Map();

  async function fetch(url, { method = 'GET', signal } = {}) {
    const view = host.current;
    if (!view || signal?.aborted || typeof url !== 'string') return failure();
    const route = new URL(url, 'https://' + routeHost + '/');
    if (route.host !== routeHost) return failure();
    let fields;
    if (route.pathname === '/api/present.host' && method === 'GET') {
      fields = { operation: 'host' };
    } else if (['/api/present.open', '/api/changes.open', '/api/changes.summary', '/api/changes.diff'].includes(route.pathname)
      && route.searchParams.get('sessionId') === view.session) {
      const changed = route.pathname === '/api/changes.open';
      const summary = route.pathname === '/api/changes.summary';
      const diff = route.pathname === '/api/changes.diff';
      const rawSeq = route.searchParams.get('seq');
      const rawIndex = route.searchParams.get('index');
      if (!/^\d+$/.test(rawSeq) || (!summary && !/^\d+$/.test(rawIndex))) return failure();
      const seq = Number(rawSeq);
      const index = Number(rawIndex);
      if (!Number.isSafeInteger(seq) || !Number.isSafeInteger(index)) return failure();
      const card = [...view.store.getSnapshot().values()]
        .find(row => summary || diff || changed ? row.changes?.seq === seq
          : row.files?.some(file => file.seq === seq && file.index === index))?.key;
      if (!card || (changed && view.review.getSnapshot()?.seq !== seq)) return failure();
      if (summary || diff) {
        if (method !== 'GET') return failure();
        fields = summary ? { operation: 'changesSummary', card, seq }
          : { operation: 'changesDiff', card, seq, index };
      } else if (method === 'GET') {
        fields = { operation: 'applications', card, seq, index };
      } else if (method === 'POST') {
        const action = route.searchParams.get('action') ?? 'open';
        if (action !== 'reveal' && action !== 'open') return failure();
        fields = { operation: 'launch', card, seq, index, action, application: route.searchParams.get('application') };
      } else return failure();
      if (changed) fields.review = view.review.getSnapshot().ticket;
    } else return failure();

    const id = ++request;
    return new Promise(resolve => {
      const abort = () => {
        pending.delete(id);
        host.emit(view, 'cancelPresentedFile', { request: id });
        resolve(failure());
      };
      signal?.addEventListener('abort', abort, { once: true });
      pending.set(id, result => {
        signal?.removeEventListener('abort', abort);
        resolve({ ok: result.status >= 200 && result.status < 300,
          status: result.status, json: async () => fields.operation === 'changesSummary'
            && globalThis.dshrClients03 && result.body && result.body.cwd === undefined
            ? { ...result.body, cwd: view.workspace } : result.body });
      });
      host.emit(view, 'presentedFile', { request: id, ...fields });
    });
  }
  const libraries = host.load({ 'open-in-app': openInAppDigest }, {
    globals: { ...globals, fetch },
    components: { Menu: props => {
      const positionAnchor = React.useContext(anchor);
      return jsx(host.primitives.Menu, { ...props, positionAnchor });
    }, async writeClipboard() {
      // Rust resolves the path from the live menu owner, never from guest text.
      try { await globals.navigator.clipboard.writeText(); return true; }
      catch { return false; }
    } },
  });
  libraries.get('open-in-app').apply(ctx);
  function Action({ entry, input }) {
    const props = React.useMemo(() => entry.descriptor.inject(), [entry]);
    const t = ctx.locale.bind(entry.descriptor.locale);
    return jsx(anchor.Provider, { value: 'presented-apps:' + input.actionUrl,
      children: jsx(entry.component, { ...props, ...input, t }) });
  }

  return {
    fetch,
    render(name, input) {
      const entry = (name === actionSeat || name === 'deliverables.review.file.actions') && ctx.slots.get(name);
      return entry ? jsx(Action, { entry, input }) : null;
    },
    result({ request, status, body }) {
      const done = pending.get(request);
      pending.delete(request);
      done?.({ status, body });
    },
    clear() {
      for (const done of pending.values()) done({ status: 503 });
      pending.clear();
    },
  };
}
