async function serveMultiplexed(handle, close, lane) {
  const protocol = 2;
  const requests = new Map();
  const lanes = new Map();
  let closing = false;
  const send = packet => new Promise((resolve, reject) => {
    if (closing) return resolve();
    process.stdout.write(JSON.stringify({ protocol, ...packet }) + '\n',
      error => error ? reject(error) : resolve());
  });
  const aborted = () => Error('executor request cancelled');

  function cancel(scope) {
    scope.abort.abort();
    scope.ack?.reject(aborted());
    scope.ack = undefined;
    if (scope.running) return;
    if (scope.lane) scope.lane.queue.delete(scope.id);
    requests.delete(scope.id);
    return send({ id: scope.id, ok: false, error: aborted().message });
  }

  function pump(key, group) {
    if (group.running || closing) return;
    const head = group.queue.entries().next().value;
    if (!head) {
      lanes.delete(key);
      return;
    }
    const [id, { scope, request, args }] = head;
    group.queue.delete(id);
    group.running = run(scope, request, args);
    void group.running.then(() => {
      group.running = undefined;
      pump(key, group);
    }, error => process.stdin.destroy(error));
  }

  async function run(scope, request, args) {
    if (scope.abort.signal.aborted) return;
    scope.running = true;
    let callbackSequence = 0;
    let callbackTail = Promise.resolve();
    const signal = scope.abort.signal;
    const callHost = (operation, args) => {
      if (!scope.open || signal.aborted) return Promise.reject(Error('executor callback is outside its active request'));
      const reply = callbackTail.then(async () => {
        signal.throwIfAborted();
        const callback = ++callbackSequence;
        const receipt = new Promise((resolve, reject) => {
          scope.ack = { callback, resolve, reject };
        });
        // Cancellation can reject the receipt while the write is still draining.
        const [value] = await Promise.all([receipt, send({ id: scope.id, callback, operation, args })]);
        return value;
      });
      callbackTail = reply.then(() => undefined, () => undefined);
      return reply;
    };
    const reply = { id: scope.id };
    try {
      let result = await handle(request.operation, args, callHost, signal);
      if (typeof request.next === 'string') {
        // The adapter owns the page cursor. Retain its lane and drain it even
        // when the requester cancels after the initial page.
        while (result?.more === true) {
          if (!signal.aborted) {
            if (typeof result.part !== 'string') throw Error('invalid executor response page');
            try {
              await callHost('executor/page', result.part);
            } catch (error) {
              if (!signal.aborted) throw error;
            }
          }
          result = await handle(request.next, null, callHost, signal);
        }
      }
      signal.throwIfAborted();
      reply.result = result ?? null;
      reply.ok = true;
    } catch (error) {
      reply.ok = false;
      reply.error = error instanceof Error ? error.message : String(error);
      if (typeof error?.code === 'string') reply.errorCode = error.code;
    }
    scope.open = false;
    await callbackTail;
    requests.delete(scope.id);
    await send(reply);
  }

  try {
    for await (const line of frames(process.stdin)) {
      const request = decodeFrame(line);
      const { id } = request;
      if (request.protocol !== protocol || !Number.isSafeInteger(id) || id <= 0) throw Error('invalid host protocol');
      let scope = requests.get(id);
      if (request.cancel === true) {
        if (scope) await cancel(scope);
        continue;
      }
      if (request.callback !== undefined) {
        const ack = scope?.ack;
        if (scope?.abort.signal.aborted) continue;
        if (!ack || request.callback !== ack.callback || typeof request.ok !== 'boolean') throw Error('invalid callback acknowledgement');
        scope.ack = undefined;
        if (request.ok) ack.resolve(request.result);
        else ack.reject(Error(request.error ?? 'host rejected the executor callback'));
        continue;
      }
      if (!scope) {
        scope = { id, parts: [], abort: new AbortController(), open: true, running: false };
        requests.set(id, scope);
      }
      if (scope.parts === undefined) throw Error('duplicate multiplexed request');
      if (typeof request.part === 'string' && request.operation === undefined) {
        scope.parts.push(request.part);
        continue;
      }
      if (typeof request.operation !== 'string' || (scope.parts.length > 0) !== (request.chunked === true)) {
        throw Error('incomplete multiplexed request');
      }
      const args = request.chunked ? JSON.parse(scope.parts.join('')) : request.args;
      scope.parts = undefined;
      const key = lane(request.operation);
      const group = lanes.get(key) ?? { queue: new Map(), running: undefined };
      lanes.set(key, group);
      scope.lane = group;
      group.queue.set(id, { scope, request, args });
      pump(key, group);
    }
  } finally {
    closing = true;
    await Promise.all([...requests.values()].map(cancel));
    await Promise.allSettled([...lanes.values()].map(group => group.running));
    await close();
  }
}
