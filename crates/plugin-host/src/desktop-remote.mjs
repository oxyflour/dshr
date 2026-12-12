import { createHash as contentHash } from 'node:crypto';
import { readFileSync as readExtension } from 'node:fs';

// Only Core may grant an installed extension. Neither an RPC caller nor a
// profile replacement may add another module to a live lease.
function extensionRows(entries, extensions) {
  return extensions.map(({ id, name, digest }) => {
    const rows = entries.filter(row => row.id === id);
    const row = rows[0];
    if (rows.length !== 1 || row.name !== name || !name.startsWith('file:') ||
        row.disabled || row.group || row.intercept || row.isolate || row.inject ||
        containsExpression(row.config) ||
        contentHash('sha256').update(readExtension(new URL(name))).digest('hex') !== digest) {
      throw Error('Expired extension registration: ' + id);
    }
    return { id, name, config: row.config ?? {} };
  });
}

async function remoteBinding(owner, { service, method }, stream) {
  if (!owner.services.includes(service)) throw Error('Unbound remote service');
  const target = owner.ctx.get(service);
  const { remoteMethods } = await import(locked('dsh-typert-protocol'));
  const binding = target && remoteMethods(target).find(row => (row.exportName ?? row.method) === method
    && row.invocation.kind === 'direct' && (row.mode === 'stream') === stream);
  if (target?.typertRemote?.serviceKey !== service || !binding) {
    throw Error('Unregistered remote method');
  }
  return target[binding.method].bind(target);
}

// Only the Core may supply an identity and committed paths. There is no
// session store, lookup service, agent loop or writable projection here.
function sessionProjection(inputs) {
  const active = new AsyncLocalStorage();
  const paths = new WeakMap();
  const workspaces = new Map();
  const read = session => {
    if (!paths.has(session)) throw Error('Unbound session');
    return paths.get(session);
  };
  inputs.set('workingDirectory', Object.freeze({
    get: session => read(session).cwd,
    ensure(agent, signal) { signal.throwIfAborted(); return read(agent.session).cwd; },
  }));
  // A manual session has no grant to launch anything on behalf of the model.
  inputs.set('sandboxPolicy', Object.freeze({
    sessionWorkspaceRoot: session => read(session).workspace,
  }));
  return {
    active, invocation: () => active.getStore(), channels: new Map(),
    bind(ctx, { id, workspace, cwd, identity }) {
      if (!id || !cwd || !workspace || workspaces.has(id) && workspaces.get(id) !== workspace) {
        throw Error('Invalid session scope');
      }
      workspaces.set(id, workspace);
      if (identity === 'id') return id;
      if (identity !== 'agent') throw Error('Unknown session identity');
      const session = Object.freeze({ id });
      paths.set(session, { workspace, cwd });
      return Object.freeze({ id, session, ctx });
    },
  };
}

function remoteArguments(owner, args, params) {
  if (!owner.scope && !args.session) return params;
  if (!owner.scope || !args.session) throw Error('Missing session scope');
  return [owner.scope.bind(owner.ctx, args.session), ...params];
}

function remoteInput(signal) {
  const queue = [];
  let waiting, closed = false;
  const done = { done: true };
  function close() {
    closed = true;
    queue.length = 0;
    waiting?.(done);
    waiting = undefined;
    signal.removeEventListener('abort', close);
    return done;
  }
  signal.addEventListener('abort', close, { once: true });
  return {
    [Symbol.asyncIterator]() { return this; },
    async next() {
      if (closed) return done;
      if (queue.length) return queue.shift();
      if (waiting) throw Error('Concurrent remote input reads');
      return new Promise(resolve => { waiting = resolve; });
    },
    return: close,
    push(value) {
      if (closed || queue.length >= 32) throw Error('Remote input unavailable');
      const item = { done: false, value };
      if (waiting) { waiting(item); waiting = undefined; } else queue.push(item);
    },
  };
}

async function streamRemote(owner, args, signal, callHost) {
  const open = await remoteBinding(owner, args, true);
  signal.throwIfAborted();
  const params = remoteArguments(owner, args, args.params);
  const run = async () => {
    for await (const value of open(...params, signal)) {
      signal.throwIfAborted();
      await validateOwner(owner);
      await callHost('stream/item', value);
    }
  };
  if (!args.channel) return run();
  const { channels, active } = owner.scope;
  if (channels.has(args.channel)) throw Error('Duplicate remote stream');
  const input = remoteInput(signal);
  channels.set(args.channel, input);
  try {
    await active.run({ uplink: () => input, uplinkWindow: 32 }, run);
  } finally {
    channels.delete(args.channel);
    input.return();
  }
}

async function callRemote(owner, args) {
  const invoke = await remoteBinding(owner, args, false);
  try {
    const endpoint = owner.callbacks.get(args.service);
    const params = endpoint ? await endpoint.argumentsFor(args.method, args.params) : args.params;
    return { ok: true, value: await invoke(...remoteArguments(owner, args, params)) };
  } catch (error) {
    return { ok: false, error: { code: error.code ?? 'unavailable', message: error.message } };
  }
}

// Run the pinned package's own schema without mounting its UI or reconciling
// a full application. Rust checks the proposed patch before committing it.
async function prepareConfig(owner, { id, name, source, changes }) {
  const entries = inspectComposition(owner.location).entries;
  const [row] = selectEntries(entries, [{ id, name, required: true }]);
  return prepareSettingsChange(row, { id, name, changes, source });
}

async function prepareSettingsChange(row, { id, name, changes, source, unset = [] }, inherited = {}) {
  const form = await settingsForm(row);
  const current = form.project(row.config, true).value;
  if (!Object.keys(changes).length && !unset.length) return { ok: true, value: current };
  if (containsExpression(changes) || ![...Object.keys(changes), ...unset].every(form.accepts)) {
    return { ok: false, section: current, error: { code: 'invalid' } };
  }
  let value;
  const candidate = { ...row.config, ...changes };
  for (const key of unset) {
    if (Object.hasOwn(inherited, key)) candidate[key] = inherited[key];
    else delete candidate[key];
  }
  try { value = form.project(candidate, true).value; }
  catch { return { ok: false, section: current, error: { code: 'invalid' } }; }
  const yaml = require('yaml');
  const doc = yaml.parseDocument(source.trim() || '[]');
  if (doc.errors.length || !yaml.isSeq(doc.contents)) throw Error('Invalid profile patch');
  let index = doc.contents.items.findLastIndex((item, i) => yaml.isMap(item) &&
    doc.getIn([i, 'id']) === id && !item.has('insert') && item.has('config'));
  if (index < 0) {
    index = doc.contents.items.length;
    doc.add(doc.createNode({ id, name, config: {} }));
  }
  for (const field of unset) doc.deleteIn([index, 'config', field]);
  for (const [field, next] of Object.entries(changes)) doc.setIn([index, 'config', field], next);
  return { ok: true, value, patch: String(doc) };
}
