import { isDeepStrictEqual } from 'node:util';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { zstdDecompressSync } from 'node:zlib';

function freezeJson(value) {
  if (value !== null && typeof value === 'object' && !Object.isFrozen(value)) {
    for (const child of Object.values(value)) freezeJson(child);
    Object.freeze(value);
  }
  return value;
}

async function openingFrame(original) {
  const iterator = original[Symbol.asyncIterator]();
  try {
    return await iterator.next();
  } finally {
    await iterator.return?.();
  }
}

export function decodeV4Snapshot(bytes) {
  const frames = [];
  let offset = 0;
  // The v4 header and every flush are separate Zstandard frames. Node's
  // convenience API returns one frame, with bytesWritten reporting input consumed.
  while (offset < bytes.length) {
    const { buffer, engine } = zstdDecompressSync(bytes.subarray(offset), { info: true });
    const consumed = engine.bytesWritten;
    if (!Number.isSafeInteger(consumed) || consumed < 1 || offset + consumed > bytes.length) {
      throw new Error('会话快照包含无效的 Zstandard 帧。');
    }
    frames.push(buffer);
    offset += consumed;
  }
  return Buffer.concat(frames);
}

function snapshotReader(root) {
  const files = new Map();
  function index() {
    for (const workspace of readdirSync(root, { withFileTypes: true })) {
      if (!workspace.isDirectory()) continue;
      const directory = join(root, workspace.name);
      for (const session of readdirSync(directory, { withFileTypes: true })) {
        if (!session.isDirectory()) continue;
        const path = join(directory, session.name, 'session.v4.jsonl.zstd');
        if (files.has(path)) continue;
        // The artifact uses a canonical filesystem slug, while the API uses the v4 identity.
        const [header, ...events] = decodeV4Snapshot(readFileSync(path)).toString('utf8').trimEnd().split('\n').map(line => JSON.parse(line));
        files.set(path, { header, events });
      }
    }
  }
  return id => {
    let snapshot = [...files.values()].find(({ header }) => header.id === id);
    if (!snapshot) {
      index();
      snapshot = [...files.values()].find(({ header }) => header.id === id);
    }
    if (!snapshot) throw new Error('找不到 Rust 会话快照。');
    const { header, events } = snapshot;
    const inheritedEventCount = header.isSeeded
      ? events.findLastIndex(event => event.type === 'session/end-seed' && event.data?.inherited === true) : 0;
    if (inheritedEventCount < 0) throw new Error('Rust 会话快照缺少继承边界。');
    return { header, events, inheritedEventCount };
  };
}

export function mountJournal(ctx, sessionId, lifetime, catalogs, snapshotRoot) {
  const journals = new Map();
  const forks = new Set();
  const controls = new Set();
  const query = ctx.sessionQuery;
  const observe = query.observeSession;
  const readEvent = query.readEvent;
  const readSnapshot = snapshotRoot && snapshotReader(snapshotRoot);
  const add = (id, initial) => {
    const journal = sessionJournal(ctx, id, lifetime, catalogs, initial, controls, readSnapshot,
      id === sessionId ? () => ctx.get('agentPresets')?.defaultId : undefined);
    journals.set(id, journal);
    return journal;
  };
  const root = add(sessionId);
  for (const entries of catalogs.values()) {
    for (const { id } of entries) add(id);
  }

  function receive(message) {
    const id = message?.sessionId;
    if (message?.type === 'dshr:subagent-open') {
      if (!journals.has(id) && journals.has(message.header.parentSession)) add(id, message);
      return;
    }
    if (message?.type === 'dshr:fork-open') {
      if (!journals.has(id)) {
        add(id);
        forks.add(id);
      }
      return;
    }
    const journal = journals.get(id);
    if (!journal) return;
    if (['dshr:journal', 'dshr:assistant', 'dshr:turn-activity'].includes(message.type)) {
      journal.receive(message);
    }
  }
  process.on('message', receive);

  async function observeSession(id, options = {}) {
    const journal = journals.get(id);
    return journal ? journal.observe(options) : observe.call(this, id, options);
  }
  query.observeSession = observeSession;
  async function readPresentedEvent(request, signal) {
    const journal = journals.get(request?.sessionId);
    const seq = request?.seq;
    if (journal && Number.isSafeInteger(seq) && seq >= 0
        && (request.before ?? 0) === 0 && (request.after ?? 0) === 0) {
      const record = await journal.presentedEvent(seq, signal);
      if (record) return record;
    }
    return readEvent.call(this, request, signal);
  }
  query.readEvent = readPresentedEvent;

  return {
    forAddress(address) {
      if (address?.kind === 'session') {
        return address.sessionId === sessionId || forks.has(address.sessionId)
          ? journals.get(address.sessionId) : undefined;
      }
      if (address?.kind === 'subagent') return journals.get(address.childSessionId);
    },
    forId: (id) => journals.get(id),
    async exportView(id, signal) {
      if (!journals.has(id)) return undefined;
      const view = new Map();
      for (const [id, journal] of [...journals]) {
        view.set(id, await journal.observe({ projectionMode: 'none', signal }));
      }
      return view;
    },
    isFork: (id) => forks.has(id),
    workingDirectories: root.workingDirectories,
    hasPromptRequest: root.hasPromptRequest,
    async *control(original, signal, ownedKeys) {
      const stream = projectionStream(controls, signal, lifetime);
      try {
        const opening = await openingFrame(original);
        if (opening.done || signal.aborted) return;
        if (opening.value.type !== 'baseline') throw new Error('Expected the official control baseline');
        await Promise.all(Array.from(journals.values(), (journal) => journal.ready));
        const { value } = opening.value;
        const projections = { ...value.projections };
        for (const [id, journal] of journals) {
          const snapshot = journal.currentProjections(signal);
          if (snapshot) projections[id] = snapshot;
        }
        stream.clear(); // The new baseline covers every queued projection change.
        yield { type: 'baseline', value: { ...value, projections } };
        for await (const frame of stream.frames()) {
          const changes = frame.sessionId === sessionId
            ? frame.changes.filter(({ key }) => !ownedKeys.has(key)) : frame.changes;
          if (changes.length) yield { ...frame, changes };
        }
      } finally {
        stream.dispose();
      }
    },
    dispose() {
      process.off('message', receive);
      if (query.observeSession === observeSession) query.observeSession = observe;
      if (query.readEvent === readPresentedEvent) query.readEvent = readEvent;
      for (const journal of journals.values()) journal.dispose();
    },
  };
}

// The private Host snapshot only seeds the original history reader. Rust owns subsequent writes.
function sessionJournal(ctx, sessionId, lifetime, catalogs, initial, controls, readSnapshot, defaultPreset) {
  const waiting = new Set();
  const projections = new Set();
  const queued = [];
  const messageIds = new Set();
  const promptRequests = new Map();
  let events;
  let header;
  let inheritedEventCount;
  let failure;
  let state;
  const wake = () => { for (const ready of waiting) ready(); };
  const assistant = assistantStream(wake);

  function indexPrompt(event) {
    const messages = event.type === 'user/message' ? [event.data]
      : event.type === 'agent/inbox/spliced' ? event.data?.inserted ?? [] : [];
    for (const { id, source } of messages) {
      if (typeof id !== 'string' || messageIds.has(id)) continue;
      messageIds.add(id);
      if (event.seq >= inheritedEventCount && ['user', 'retry'].includes(source?.kind)
        && typeof source.rpcId === 'string' && !promptRequests.has(source.rpcId)) promptRequests.set(source.rpcId, id);
    }
  }

  function append(event) {
    if (!Number.isSafeInteger(event?.seq) || event.seq < 0 || typeof event.type !== 'string') {
      throw new Error('Invalid committed event for the selected session');
    }
    if (event.seq < events.length) return;
    if (event.seq !== events.length) {
      throw new Error(`Selected session journal is missing event ${events.length}`);
    }
    const previous = watchedProjections();
    events.push(freezeJson(event));
    indexPrompt(event);
    assistant.committed(event);
    if (previous) publishProjections(previous, event);
    wake();
  }

  function accept(message) {
    if (message.type === 'dshr:journal') append(message.event);
    if (message.type === 'dshr:assistant') assistant.append(message.batch);
    if (message.type === 'dshr:turn-activity' && message.running === false) {
      assistant.abandon(events.length - 1);
    }
  }

  const receive = (message) => {
    if (failure) return;
    try {
      if (events) accept(message);
      else queued.push(message);
    } catch (error) {
      failure = error;
      wake();
    }
  };

  const seed = (async () => {
    if (initial) {
      header = freezeJson(initial.header);
      inheritedEventCount = initial.inheritedEventCount;
      events = [];
      return;
    }
    if (readSnapshot) {
      const snapshot = readSnapshot(sessionId);
      header = freezeJson(snapshot.header);
      inheritedEventCount = snapshot.inheritedEventCount;
      events = snapshot.events.map(freezeJson);
      for (const event of events) {
        indexPrompt(event);
        assistant.committed(event);
      }
      for (const message of queued.splice(0)) accept(message);
      return;
    }
    const handle = await ctx.sessionPersistence.open(sessionId, 'read', { signal: lifetime });
    try {
      const read = await handle.read(0, undefined, { signal: lifetime });
      header = freezeJson({ ...handle.header });
      inheritedEventCount = handle.inheritedEventCount;
      events = read.events.map(freezeJson);
      for (const event of events) {
        indexPrompt(event);
        assistant.committed(event);
      }
      for (const message of queued.splice(0)) accept(message);
    } finally {
      await handle.close();
    }
  })().catch((error) => {
    failure = error;
  }).finally(wake);

  function verify(signal) {
    signal?.throwIfAborted();
    lifetime.throwIfAborted();
    if (failure) throw failure;
  }

  function withStoredCatalog(snapshot) {
    const stored = catalogs.get(sessionId);
    if (!snapshot || !stored?.length) return snapshot;
    const existing = snapshot.values.subagentCatalog ?? [];
    const ids = new Set(existing.map(({ id }) => id));
    const missing = stored.filter(({ id }) => !ids.has(id)).sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id));
    if (!missing.length) return snapshot;
    return { ...snapshot, values: { ...snapshot.values, subagentCatalog: [...existing, ...missing] } };
  }

  function presentSnapshot(snapshot) {
    snapshot = withStoredCatalog(snapshot);
    const values = snapshot?.values;
    if (values?.sessionListMetadata?.blank === true && values.agentPreset == null) {
      const agentPreset = defaultPreset?.();
      if (agentPreset !== undefined) return { ...snapshot, values: { ...values, agentPreset } };
    }
    return snapshot;
  }

  async function observe(options) {
    await seed;
    verify(options.signal);
    const end = events.length;
    let records;
    const projections = options.projectionMode === 'none' ? undefined : project().snapshot;
    function lease() {
      let disposed = false;
      return {
        source: 'live',
        header,
        inheritedEventCount,
        cursor: end - 1,
        get events() { return records ??= Object.freeze(events.slice(0, end)); },
        ...(projections === undefined ? {} : { projections }),
        retain() {
          if (disposed) throw new Error('Selected session observation has been disposed');
          return lease();
        },
        [Symbol.dispose]() { disposed = true; },
      };
    }
    return lease();
  }
  function project() {
    const restored = ctx.sessionProjections.restore({}, events, 0, header, inheritedEventCount);
    return { ...restored, snapshot: presentSnapshot(restored.snapshot) };
  }

  function watchedProjections() {
    if (!events || !controls.size && !projections.size) {
      state = undefined;
      return undefined;
    }
    return state ??= project();
  }

  function publishProjections(previous, event) {
    if (event) {
      try {
        const restored = ctx.sessionProjections.restore(
          previous.checkpoint, [event], event.seq, header, inheritedEventCount,
        );
        state = { ...restored, snapshot: presentSnapshot(restored.snapshot) };
      } catch {
        // A hot-loaded projection unit may not have a row in the previous checkpoint.
        state = project();
      }
    }
    const changes = Object.entries(state.snapshot.values)
      .filter(([key, value]) => !isDeepStrictEqual(value, previous.snapshot.values[key]))
      .map(([key, val]) => ({ key, val }));
    if (!changes.length) return;
    const frame = { type: 'projection', seq: state.snapshot.asOfSeq, changes };
    for (const listener of projections) listener(frame);
    for (const listener of controls) listener({ ...frame, sessionId });
  }

  function waitForJournal(signal) {
    return new Promise((resolve) => {
      const ready = () => {
        waiting.delete(ready);
        signal.removeEventListener('abort', ready);
        resolve();
      };
      waiting.add(ready);
      signal.addEventListener('abort', ready, { once: true });
    });
  }

  async function* after(cursor, signal, stream) {
    const active = AbortSignal.any([signal, lifetime]);
    await seed;
    while (!active.aborted) {
      verify(active);
      const frame = stream?.take(cursor);
      if (frame) {
        yield frame;
        continue;
      }
      if (cursor < events.length - 1) {
        yield { type: 'event', event: events[++cursor] };
        continue;
      }
      if (active.aborted) break;
      verify(active);
      await waitForJournal(active);
    }
  }

  return {
    ready: seed,
    observe,
    receive,
    currentProjections(signal) {
      verify(signal);
      return events && project().snapshot;
    },
    summaryProjections(signal) {
      verify(signal);
      if (!events) return undefined;
      const { asOfSeq, values } = project().snapshot;
      const keys = ctx.sessionProjections.summaryKeys();
      const summary = Object.fromEntries(Object.entries(values).filter(([key]) => keys.has(key)));
      return { metadata: values.sessionListMetadata,
        projections: Object.keys(summary).length === 0 ? undefined : { kind: 'sequenced', asOfSeq, values: summary } };
    },
    async workingDirectories() {
      await seed;
      verify();
      const workspace = header.cwd;
      const current = events.findLast((event) => event.type === 'working-directory/change')?.data.cwd ?? workspace;
      return { workspace, current };
    },
    async presentedEvent(seq, signal) {
      await seed;
      verify(signal);
      const target = events[seq];
      if (target?.type !== 'deliverables/presented') return undefined;
      return structuredClone({ session: header, inheritedEventCount, target, events: [target], startSeq: seq, endSeq: seq });
    },
    workspaceChange(seq) {
      verify();
      const event = events?.[seq];
      if (event?.type === 'workspace/changes') return { event, workspace: header.cwd };
    },
    async waitForCommit(seq) {
      const signal = AbortSignal.any([lifetime, AbortSignal.timeout(1500)]);
      while (!signal.aborted && !failure && (events?.length ?? 0) <= seq) await waitForJournal(signal);
    },
    async hasPromptRequest(id, signal) {
      await seed;
      verify(signal);
      return promptRequests.has(id);
    },
    async promptReceipt(id, signal) {
      await seed;
      verify(signal);
      return promptRequests.get(id);
    },
    async *follow(original, signal, withAssistant) {
      const opening = await openingFrame(original);
      if (opening.done || signal.aborted) return;
      if (opening.value.type !== 'snapshot') throw new Error('Expected the official history snapshot');
      const cursor = opening.value.cursor;
      const stream = withAssistant ? assistant.follow(cursor) : undefined;
      try {
        yield stream ? { ...opening.value, assistantStream: stream.baseline } : opening.value;
        yield* after(cursor, signal, stream);
      } finally {
        stream?.dispose();
      }
    },
    async *observeEvents(address, signal) {
      await seed;
      verify(signal);
      const cursor = events.length - 1;
      yield { type: 'ready' };
      if (address.kind === 'subagent') {
        const identity = project().snapshot.values.subagent;
        if (header.parentSession !== address.parentSessionId || !identity
          || identity.seq < inheritedEventCount
          || (address.mode !== 'unknown' && address.mode !== identity.mode)) return;
      }
      yield* after(cursor, signal);
    },
    async *observeProjections(signal) {
      await seed;
      verify(signal);
      const stream = projectionStream(projections, signal, lifetime);
      try {
        yield { type: 'ready' };
        yield* stream.frames();
      } finally {
        stream.dispose();
      }
    },
    dispose() {
      failure ??= new Error('Selected session journal has closed');
      wake();
    },
  };
}

function projectionStream(listeners, signal, lifetime) {
  const active = AbortSignal.any([signal, lifetime]);
  let queue = [];
  let wake = Promise.withResolvers();
  const notify = (frame) => {
    queue.push(frame);
    wake.resolve();
  };
  const stop = () => wake.resolve();
  listeners.add(notify);
  active.addEventListener('abort', stop, { once: true });
  return {
    clear() { queue = []; },
    async *frames() {
      while (!active.aborted) {
        if (!queue.length) {
          wake = Promise.withResolvers();
          await wake.promise;
        }
        const batch = queue;
        queue = [];
        for (const frame of batch) {
          if (active.aborted) return;
          yield frame;
        }
      }
    },
    dispose() {
      listeners.delete(notify);
      active.removeEventListener('abort', stop);
    },
  };
}

function assistantStream(wake) {
  let revision = 0;
  let settledThrough = -1;
  let attempt;
  const following = new Set();

  function publish(afterSeq, frame) {
    const item = { afterSeq, value: { type: 'assistant-stream', frame: { ...frame, revision: ++revision } } };
    for (const queue of following) queue.push(item);
    wake();
    return item;
  }

  function end(afterSeq, outcome) {
    if (!attempt) return;
    publish(Math.max(afterSeq, attempt.start.afterSeq), {
      type: 'end', attemptId: attempt.start.value.frame.attemptId, index: attempt.chunks.length, outcome,
    });
    attempt = undefined;
  }

  return {
    append({ turn, step, startedAfterSeq, first, chunks }) {
      // The Host drains durable writes first. A catch-up may already cover a whole attempt.
      if (startedAfterSeq < settledThrough) return;
      if (attempt?.start.afterSeq !== startedAfterSeq) {
        if (first !== 0) throw new Error('Selected assistant stream opened without its prefix');
        end(startedAfterSeq, { kind: 'abandoned' });
        const attemptId = `rust:${startedAfterSeq}`;
        attempt = { start: publish(startedAfterSeq, { type: 'start', attemptId, startedAfterSeq, turn, step }), chunks: [] };
      }
      if (first !== attempt.chunks.length) throw new Error('Selected assistant stream chunk is out of sequence');
      const { attemptId } = attempt.start.value.frame;
      for (const { time, ...chunk } of chunks) {
        attempt.chunks.push(publish(startedAfterSeq, {
          type: 'chunk', attemptId, index: attempt.chunks.length, time, chunk,
        }));
      }
    },
    committed(event) {
      const settled = event.type === 'assistant/attempt'
        || event.type === 'assistant/message' && event.surfaceOp === 'append';
      if (!settled && !['step/end', 'turn/end'].includes(event.type)) return;
      settledThrough = event.seq;
      if (!attempt || event.seq <= attempt.start.afterSeq) return;
      const { turn, step } = attempt.start.value.frame;
      if (turn !== event.data.turn || event.type !== 'turn/end' && step !== event.data.step) return;
      end(event.seq, settled ? { kind: 'committed', eventType: event.type, seq: event.seq } : { kind: 'abandoned' });
    },
    abandon(cursor) {
      end(cursor, { kind: 'abandoned' });
    },
    follow(cursor) {
      const queue = [];
      let offset = 0;
      let baseline = { revision };
      if (attempt) {
        const { attemptId, startedAfterSeq, turn, step } = attempt.start.value.frame;
        if (startedAfterSeq <= cursor) {
          const stream = attempt.chunks.map(({ value: { frame: { time, chunk } } }) => ({ type: 'chunk', time, chunk }));
          baseline = { revision, activeAttempt: { attemptId, startedAfterSeq, turn, step, nextIndex: stream.length, stream } };
        } else {
          // The model started after the original controller took this history snapshot.
          queue.push(attempt.start);
          for (const chunk of attempt.chunks) queue.push(chunk);
          baseline = { revision: attempt.start.value.frame.revision - 1 };
        }
      }
      following.add(queue);
      return {
        baseline,
        take(seq) {
          const item = queue[offset];
          if (!item || item.afterSeq > seq) return undefined;
          offset++;
          if (offset >= 128 || offset === queue.length) {
            queue.splice(0, offset);
            offset = 0;
          }
          return item.value;
        },
        dispose() { following.delete(queue); },
      };
    },
  };
}
