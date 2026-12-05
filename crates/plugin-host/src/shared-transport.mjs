import { createInterface } from 'node:readline';

async function serveShared(handle, close) {
  const protocol = 2;
  const pending = new Map();
  const parts = new Map();
  const tasks = new Set();
  const write = (id, frame) => {
    const line = JSON.stringify({ protocol, id, ...frame });
    if (Buffer.byteLength(line) >= 8 * 1024 * 1024) throw Error('shared Cordis reply frame exceeds 8 MiB');
    process.stdout.write(line + '\n');
  };
  let lastId = 0;

  function cancel(state) {
    state.controller.abort(Error('shared Cordis request cancelled'));
    state.receipt?.reject(state.controller.signal.reason);
    state.receipt = undefined;
  }

  function dispatch({ id, operation }, args) {
    const controller = new AbortController();
    const { signal } = controller;
    const state = { controller, receipt: undefined };
    pending.set(id, state);
    let seq = 0;
    let tail = Promise.resolve();
    let accepting = true;
    function callHost(operation, args) {
      if (!accepting) return Promise.reject(Error('callback is outside its active shared request'));
      const result = tail.then(() => {
        signal.throwIfAborted();
        return new Promise((resolve, reject) => {
          state.receipt = { seq: ++seq, resolve, reject };
          try {
            write(id, { type: 'callback', seq, operation, args });
          } catch (error) {
            state.receipt = undefined;
            seq--;
            reject(error);
          }
        });
      });
      tail = result.catch(() => {});
      return result;
    }
    const task = (async () => {
      let reply;
      try {
        const result = await handle(operation, args, { signal, callHost });
        reply = { type: 'result', result: result ?? null };
      } catch (error) {
        reply = { type: 'error', error: error instanceof Error ? error.message : String(error) };
      } finally {
        accepting = false;
      }
      await tail;
      if (!signal.aborted) write(id, reply);
    })().catch(error => {
      if (!signal.aborted) write(id, { type: 'error', error: String(error) });
    }).finally(() => {
      pending.delete(id);
      tasks.delete(task);
    });
    tasks.add(task);
  }

  try {
    for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
      const frame = JSON.parse(line);
      const { id, type } = frame;
      if (frame.protocol !== protocol || !Number.isSafeInteger(id) || id <= 0) throw Error('invalid shared host frame');
      if (type === 'part') {
        if (id <= lastId || typeof frame.part !== 'string') throw Error('invalid shared request part');
        if (!parts.has(id)) parts.set(id, []);
        parts.get(id).push(frame.part);
      } else if (type === 'request') {
        if (id <= lastId || typeof frame.operation !== 'string') throw Error('invalid shared request');
        lastId = id;
        const chunks = parts.get(id);
        parts.delete(id);
        dispatch(frame, chunks ? JSON.parse(chunks.join('')) : frame.args);
      } else if (type === 'cancel' || type === 'receipt') {
        if (type === 'cancel') parts.delete(id);
        else if (id > lastId) throw Error('shared receipt is outside its request');
        const state = pending.get(id);
        if (!state || state.controller.signal.aborted) continue;
        if (type === 'cancel') {
          cancel(state);
        } else {
          const receipt = state.receipt;
          if (!receipt || frame.seq !== receipt.seq || typeof frame.ok !== 'boolean') {
            throw Error('shared callback receipt does not match its request');
          }
          state.receipt = undefined;
          if (frame.ok) receipt.resolve(frame.result);
          else receipt.reject(Error(frame.error ?? 'Rust host rejected the shared callback'));
        }
      } else throw Error('unknown shared host frame');
    }
  } finally {
    for (const state of pending.values()) cancel(state);
    await Promise.allSettled(tasks);
    await close();
  }
}
