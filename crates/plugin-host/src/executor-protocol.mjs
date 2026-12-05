async function* frames(stream) {
  // JSON allows raw Unicode line and paragraph separators inside strings.
  // The Rust protocol writes a literal LF only at the end of a frame.
  stream.setEncoding('utf8');
  const fragments = [];
  for await (const chunk of stream) {
    const lines = chunk.split('\n');
    for (let i = 0; i + 1 < lines.length; i++) {
      fragments.push(lines[i]);
      yield fragments.join('');
      fragments.length = 0;
    }
    if (lines.at(-1)) fragments.push(lines.at(-1));
  }
  if (fragments.length > 0) throw Error('incomplete executor IPC frame');
}

function decodeFrame(line) {
  try {
    return JSON.parse(line);
  } catch {
    throw Error('invalid executor IPC JSON');
  }
}

async function serveExecutor(handle, close, lane = () => 'default') {
  if (process.env.DSHR_IPC_MUX === '1') {
    delete process.env.DSHR_IPC_MUX;
    return serveMultiplexed(handle, close, lane);
  }
  const protocol = 1;
  const input = frames(process.stdin);
  let requestParts = [];
  async function dispatch(operation, args, callHost) {
    if (operation === 'request-part') {
      if (typeof args !== 'string') throw Error('invalid plugin request part');
      requestParts.push(args);
      return null;
    }
    if (operation === 'request-commit') {
      const parts = requestParts;
      requestParts = [];
      return handle(args, JSON.parse(parts.join('')), callHost);
    }
    if (requestParts.length !== 0) throw Error('previous plugin request has not been committed');
    return handle(operation, args, callHost);
  }

  try {
    for (;;) {
      const { value: line, done } = await input.next();
      if (done) break;
      const request = decodeFrame(line);
      if (request.protocol !== protocol || !Number.isSafeInteger(request.id)) throw Error('invalid host protocol');
      let callbackSeq = 0;
      let callbackTail = Promise.resolve();
      let scopeOpen = true;
      const callHost = (operation, args) => {
        if (!scopeOpen) return Promise.reject(Error('executor callback is outside its active request'));
        const reply = callbackTail.then(async () => {
          const callback = ++callbackSeq;
          process.stdout.write(JSON.stringify({ protocol, id: request.id, callback, operation, args }) + '\n');
          const receipt = await input.next();
          if (receipt.done) throw Error('host closed before acknowledging the executor callback');
          const ack = decodeFrame(receipt.value);
          if (ack.protocol !== protocol || ack.id !== request.id || ack.callback !== callback
            || typeof ack.ok !== 'boolean') throw Error('callback acknowledgement does not match its request');
          if (!ack.ok) throw Error(ack.error ?? 'host rejected the executor callback');
          return ack.result;
        });
        callbackTail = reply.then(() => undefined, () => undefined);
        return reply;
      };
      const reply = { protocol, id: request.id };
      try {
        reply.result = await dispatch(request.operation, request.args, callHost);
        reply.ok = true;
      } catch (error) {
        reply.ok = false;
        reply.error = error instanceof Error ? error.message : String(error);
      }
      scopeOpen = false;
      await callbackTail;
      process.stdout.write(JSON.stringify(reply) + '\n');
    }
  } finally {
    await close();
  }
}
