import { createMcpDispatch } from '../../plugin-host/src/desktop-mcp-dispatch.mjs';
export { hasMcpServers } from '../../plugin-host/src/desktop-mcp-dispatch.mjs';

export function mountMcp(ctx, lifetime, selectedSession) {
  const pending = new Map();
  const ownedSessions = new Map();
  function acquireSession(id, workspace, delegation) {
    let entry = ownedSessions.get(id);
    if (!entry) {
      const current = ctx.sessions.get(id);
      if (current) return current.header.cwd === workspace ? { live: current, release() {} } : undefined;
      // Rust owns the durable checkpoints. No creation event or writes are
      // published for this temporary, read-only session in the original store.
      const live = ctx.sessions.prepare(id, { meta: { cwd: workspace, ...delegation } });
      entry = { live, detach: ctx.sessions.enter(live), count: 0 };
      ownedSessions.set(id, entry);
    }
    if (entry.live.header.cwd !== workspace) return undefined;
    entry.count++;
    return { live: entry.live, release() {
      if (--entry.count === 0) {
        ownedSessions.delete(id);
        entry.detach();
      }
    } };
  }

  const handle = createMcpDispatch(ctx, selectedSession, {
    scope: process.env.DSHR_COMPAT_SCOPE_MODULE,
    pipeline: process.env.DSHR_COMPAT_MCP_PIPELINE_MODULE,
    acquireSession,
  });
  function receive(message) {
    const { type, id, request } = message ?? {};
    if (type === 'dshr:mcp-cancel') {
      pending.get(id)?.abort();
      return;
    }
    if (type !== 'dshr:mcp-request' || lifetime.aborted || pending.has(id)) return;
    const local = new AbortController();
    pending.set(id, local);
    const signal = AbortSignal.any([lifetime, local.signal]);
    void handle(request, signal).catch(() => null).then(async result => {
      let payload = JSON.stringify(result);
      if (Buffer.byteLength(payload) > 288 * 1024 * 1024) payload = 'null';
      for (let offset = 0; process.connected && !signal.aborted && offset < payload.length;) {
        let end = Math.min(offset + 128 * 1024, payload.length);
        if (end < payload.length && /[\uD800-\uDBFF]/.test(payload[end - 1])) end--;
        const part = payload.slice(offset, end);
        offset = end;
        await new Promise(resolve => process.send(
          { type: 'dshr:mcp-result', id, part, more: offset < payload.length }, resolve,
        ));
      }
    }).catch(() => local.abort()).finally(() => pending.delete(id));
  }
  process.on('message', receive);
  return () => {
    process.off('message', receive);
    for (const controller of pending.values()) controller.abort();
  };
}
