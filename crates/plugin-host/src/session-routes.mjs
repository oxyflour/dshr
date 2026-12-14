// The CLI supplies a default context. Shared calls always supply their own
// context, so snapshots and flush callbacks cannot cross owner boundaries.
async function registrySession(loadDsh, context, id, header, events, cut, mode) {
  const { ArraySessionData } = await loadDsh('dsh-session-data');
  const { checkSessionLog } = await loadDsh('dsh-session');
  const log = checkSessionLog(id, header, events, cut, mode === 'create' ? 'snapshot' : 'detached');
  return context.sessions.prepare(new ArraySessionData(log, context.sessionData), { mode });
}

function sessionRoutes(loadDsh, context, registryRelease = false) {
  async function onSnapshot({ header, events }, operation, host = context) {
    const { type, ...meta } = header;
    if (type !== 'session' || meta.version !== 4) throw Error('expected a v4 session snapshot');
    const cut = meta.isSeeded ? events.findLastIndex((event) => event.type === 'session/end-seed' && event.data.inherited === true) : 0;
    if (cut < 0) throw Error('seeded snapshot has no inherited boundary');
    const length = events.length;
    const { SessionLogOffset } = await loadDsh('dsh-session');
    const session = registryRelease
      ? await registrySession(loadDsh, host, meta.id, meta, events, SessionLogOffset(cut), 'restore')
      : host.sessions.prepare(meta.id, { meta, seed: events, inheritedEventCount: SessionLogOffset(cut), eventState: 'detached' });
    const detach = host.sessions.enter(session);
    try {
      host.sessions.announce(session);
      // Session.fromRestore can append a local resume boundary. It belongs to the
      // short-lived JS view. Events from the requested operation can be committed to Rust's log.
      if (session.seq !== length) {
        const boundary = session.eventAt(length);
        if (session.seq !== length + 1 || boundary?.type !== 'session/end-seed' || Object.keys(boundary.data).length !== 0) {
          throw Error('unexpected event while attaching the session snapshot');
        }
      }
      return await operation(session, length);
    } finally {
      detach();
    }
  }

  function installSessionRoute(session, startSeq, generation, callHost, host = context) {
    let boundary = session.seq - startSeq;
    let next = startSeq;
    let pending = [];
    let issue;
    let draining;
    const offEvent = host.on('session/event', (origin, event) => {
      if (origin !== session) return;
      if (event.seq !== next + boundary + pending.length) {
        issue ??= new Error('noncontiguous live JS session events');
        return;
      }
      pending.push({ ...event, seq: event.seq - boundary });
    });
    async function flush() {
      do {
        if (issue) throw issue;
        const events = pending.slice();
        const receipt = await callHost('session/flush', { session: session.id, generation, startSeq: next, events });
        if (receipt.nextSeq !== next + events.length) throw Error('host did not confirm the session flush cursor');
        pending.splice(0, events.length);
        next = receipt.nextSeq;
      } while (pending.length > 0 || issue);
    }
    function startDrain(operation) {
      draining = operation().finally(() => { draining = undefined; });
      return draining;
    }
    const offFlush = host.on('session/flush', (origin) => {
      if (origin === session) return draining ?? startDrain(flush);
    });
    return {
      durableSeq: () => next,
      expectedSeq: () => session.seq - boundary,
      async withHostEvents(operation) {
        while (draining) await draining;
        return startDrain(async () => {
          if (pending.length || issue) await flush();
          const receipt = await operation(next);
          const added = receipt.nextSeq - next;
          if (!Number.isSafeInteger(added) || added < 0) throw Error('invalid host event cursor');
          // The local snapshot omits Rust-owned events. Move queued JS events past them.
          boundary -= added;
          next = receipt.nextSeq;
          for (const event of pending) event.seq += added;
          if (pending.length || issue) await flush();
          return receipt;
        });
      },
      async dispose() {
        await offFlush();
        await offEvent();
      },
    };
  }
  return { onSnapshot, installSessionRoute };
}
