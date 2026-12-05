const MODEL_BATCH_MS = 8;
const MODEL_BATCH_COUNT = 32;
const MODEL_BATCH_BYTES = 64 * 1024;

async function sendModelDeltas(flow, abort, callHost, deltaOf) {
  const source = flow[Symbol.asyncIterator]();
  const elapsed = Symbol('model batch deadline');
  let next;
  let deadline;
  let timer;
  let first = true;
  let completed = false;
  let deltas = [];
  let bytes = 0;

  async function flush() {
    clearTimeout(timer);
    deadline = undefined;
    if (!deltas.length) return;
    const batch = deltas;
    deltas = [];
    bytes = 0;
    // One receipt at a time bounds backpressure even if the consumer stalls.
    await callHost('model/deltas', batch);
  }

  try {
    for (;;) {
      let item;
      let delta;
      try {
        next ??= source.next();
        item = await (deadline ? Promise.race([next, deadline]) : next);
        if (item !== elapsed && !item.done) delta = deltaOf(item.value);
      } catch (error) {
        await flush();
        throw error;
      }
      if (item === elapsed) {
        await flush();
        continue;
      }
      next = undefined;
      if (item.done) {
        completed = true;
        await flush();
        return;
      }

      if (delta === undefined) continue;
      if (first) {
        first = false;
        await callHost('model/deltas', [delta]);
        continue;
      }

      const size = Buffer.byteLength(JSON.stringify(delta)) + 1;
      if (bytes + size > MODEL_BATCH_BYTES) await flush();
      deltas.push(delta);
      bytes += size;
      if (deltas.length >= MODEL_BATCH_COUNT || bytes >= MODEL_BATCH_BYTES) {
        await flush();
      } else {
        deadline ??= new Promise(resolve => {
          timer = setTimeout(resolve, MODEL_BATCH_MS, elapsed);
        });
      }
    }
  } finally {
    clearTimeout(timer);
    if (!completed) {
      abort.abort();
      await source.return?.();
    }
  }
}
