import assert from 'node:assert/strict';
import { test } from 'node:test';
import { nodes, startHostedWorker } from './react-test-worker.mjs';
import { followSessionProjections } from './react-session-projections.mjs';

const businessDeclaration = { kind: 'keyed', scope: 'session' };

test('Cordis projection subscription replays changes newer than its baseline and closes with the session', { timeout: 5000 }, async t => {
  const opened = Promise.withResolvers();
  const updated = Promise.withResolvers();
  const views = [];
  let socket;
  const original = Object.getOwnPropertyDescriptor(globalThis, 'WebSocket');
  class ProjectionSocket extends EventTarget {
    constructor() {
      super();
      socket = this;
      queueMicrotask(() => this.dispatchEvent(new Event('open')));
    }
    send(data) {
      const { endpoint, payload } = JSON.parse(data);
      assert.equal(endpoint, 'session/control');
      assert.deepEqual(payload.args, {});
      opened.resolve();
    }
    deliver(streamId, value) {
      this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ type: 'item', streamId, value }) }));
    }
    close() {
      this.closed = true;
      this.dispatchEvent(new Event('close'));
    }
  }
  Object.defineProperty(globalThis, 'WebSocket', { configurable: true, writable: true, value: ProjectionSocket });
  t.after(() => Object.defineProperty(globalThis, 'WebSocket', original));
  const lifetime = new AbortController();
  const follow = followSessionProjections({ origin: 'http://127.0.0.1', cookie: 'fixture' }, 'owner', lifetime.signal, values => {
    views.push({ ...values });
    if (views.length === 3) updated.resolve();
  });
  await opened.promise;
  socket.deliver('gpui-projections', { type: 'baseline', value: { projections: {
    owner: { asOfSeq: 3, values: { goal: null, plan: { active: false } } },
    foreign: { asOfSeq: 7, values: { goal: 'foreign' } },
  } } });
  const change = (sessionId, seq, val) => ({ type: 'projection', sessionId, seq, changes: [{ key: 'goal', val }] });
  socket.deliver('foreign', change('owner', 8, 'other stream'));
  socket.deliver('gpui-projections', change('foreign', 7, 'other session'));
  socket.deliver('gpui-projections', change('owner', 2, 'stale'));
  socket.deliver('gpui-projections', change('owner', 5, { goal: { objective: 'new' } }));
  socket.deliver('gpui-projections', { type: 'projection', sessionId: 'owner', seq: 4,
    changes: [{ key: 'plan', val: { active: true } }] });
  await updated.promise;
  lifetime.abort();
  await assert.rejects(follow, { name: 'AbortError' });
  assert.equal(socket.closed, true);
  assert.deepEqual(views, [
    { goal: null, plan: { active: false } },
    { goal: { goal: { objective: 'new' } }, plan: { active: false } },
    { goal: { goal: { objective: 'new' } }, plan: { active: true } },
  ]);
});

test('locked Cordis Client Runner seats, updates and retracts a React business view', { timeout: 15000 }, async t => {
  const { send, next, close } = startHostedWorker(t, 'cordis');
  let id = 0;
  const request = async (kind, fields) => {
    const requestId = ++id;
    send({ kind, id: requestId, ...fields });
    const result = await next(message => message.kind === 'runtimeError' || message.id === requestId);
    assert.notEqual(result.kind, 'runtimeError', result.text);
    return result.result;
  };
  const code = `
    if (typeof globalThis.process !== 'undefined' || typeof globalThis.Buffer !== 'undefined') {
      throw new Error('unexpected Node capability');
    }
    styles.insert('.fixture { color: #238000; }');
    return { inject: ['slots'], apply(ctx) {
      ctx.slots.register({ name: 'tool.view.cordis', key: 'self' }, ({ packageId }) => {
        const [count, setCount] = React.useState(0);
        return React.createElement('button', {
          'aria-label': 'Increment Cordis fixture', className: 'fixture',
          onClick: () => setCount(c => c + 1),
        }, packageId + ' / ' + count);
      });
    } };
  `;
  const half = { agentId: 'owner', pluginId: 'demo', packageId: 'v1', pluginRunId: 'run1', name: 'Demo', code };
  const owner = { packageId: half.packageId, pluginId: half.pluginId, pluginRunId: half.pluginRunId };
  const loaded = await request('load', { half, businessDeclaration });
  assert.equal(loaded.ok, true, JSON.stringify(loaded));
  assert.deepEqual(loaded.waitingFor ?? [], []);
  const rendered = async expected => {
    const message = await next(value => value.kind === 'runtimeError' || value.kind === 'frame'
      && nodes(value.tree).some(node => node.text === expected));
    assert.notEqual(message.kind, 'runtimeError', message.text);
    return message;
  };

  send({ kind: 'render', key: 'run-card', owner });
  let frame = await rendered('v1 / 0');
  const button = frame.tree;
  assert.equal(button.tag, 'button');
  assert.equal(button.label, 'Increment Cordis fixture');
  assert.deepEqual(button.eventNames, ['onClick']);
  assert.deepEqual(frame.styles, ['.fixture { color: #238000; }']);
  send({ kind: 'event', key: 'run-card', node: button.id, event: 'onClick' });
  await rendered('v1 / 1');

  const stale = await request('render', { key: 'stale', owner: { ...owner, pluginRunId: 'earlier' } });
  assert.equal(stale.ok, false);
  await request('retract', { pluginId: 'demo', pluginRunId: 'earlier' });
  send({ kind: 'event', key: 'run-card', node: button.id, event: 'onClick' });
  await rendered('v1 / 2');
  await request('retract', owner);
  assert.equal((await request('render', { key: 'run-card', owner })).ok, false);
  await close();
});

test('Cordis business slots follow late registration and clean up a shadowing entry', { timeout: 8000 }, async t => {
  const { send, next, close } = startHostedWorker(t, 'cordis');
  const owner = { pluginId: 'demo', packageId: 'v1', pluginRunId: 'run1' };
  const half = { ...owner, agentId: 'owner', name: 'Slot fixture', code: `
    return { inject: ['slots'], apply(ctx) {
      const slot = 'tool.view.cordis';
      let restored = 0;
      ctx.slots.inject('unsupported.slot', () => { throw new Error('Undeclared slot executed'); });
      void host.call('ready').then(() => ctx.slots.inject(slot, () => ctx.slots.register({ name: slot, key: 'self' }, () => {
        const promote = () => {
          const restore = ctx.slots.inject(slot, function* () {
            yield ctx.slots.register({ name: slot, key: 'self' }, () =>
              React.createElement('button', { onClick: () => { void restore(); } }, 'replacement'));
            yield () => { restored++; };
          });
        };
        return React.createElement('button', { onClick: promote }, 'original ' + restored);
      })));
    } };
  ` };
  const result = async id => {
    const response = await next(message => message.kind === 'runtimeError' || message.id === id);
    assert.notEqual(response.kind, 'runtimeError', response.text);
    return response.result;
  };
  const rendered = expected => next(message => message.key === 'run-card'
    && nodes(message.tree).some(node => node.text === expected));
  const click = frame => send({ kind: 'event', key: 'run-card', node: frame.tree.id, event: 'onClick' });

  send({ kind: 'load', id: 'load', half, businessDeclaration });
  const ready = await next(message => message.kind === 'invoke' && message.method === 'ready');
  assert.equal((await result('load')).ok, true);
  send({ kind: 'render', id: 'render', key: 'run-card', owner });
  assert.equal((await result('render')).ok, true);
  send({ kind: 'reply', request: ready.request, ok: true, result: null });
  click(await rendered('original 0'));
  click(await rendered('replacement'));
  await rendered('original 1');
  send({ kind: 'closeView', id: 'close-view', key: 'run-card' });
  assert.equal((await result('close-view')).ok, true);
  send({ kind: 'render', key: 'run-card', owner });
  await rendered('original 1');
  await close();
});

test('the Cordis Client compartment stops a package that exceeds the execution window', { timeout: 5000 }, async t => {
  const { send, next, close } = startHostedWorker(t, 'cordis');
  send({ kind: 'load', id: 1, half: { agentId: 'owner', pluginId: 'slow', packageId: 'v1',
    pluginRunId: 'run1', name: 'Slow fixture', code: 'await Promise.resolve(); for (;;) {}' } });
  const failure = await next(message => message.kind === 'runtimeError');
  assert.match(failure.text, /timed out/);
  await close();
});

test('locked Cordis timer and theme services own their effects until the Client run retracts', { timeout: 8000 }, async t => {
  const { send, next, close } = startHostedWorker(t, 'cordis');
  const request = async (id, kind, fields) => {
    send({ id, kind, ...fields });
    const result = await next(message => message.id === id || message.kind === 'runtimeError');
    assert.notEqual(result.kind, 'runtimeError', result.text);
    return result.result;
  };
  const owner = { pluginId: 'services', packageId: 'v1', pluginRunId: 'run1' };
  const half = { ...owner, name: 'Services fixture', agentId: 'owner', code: `
    return { inject: ['slots', 'theme', 'timer'], async apply(ctx) {
      await ctx.timer.timeout(20);
      let changes = 0;
      ctx.on('theme/change', () => changes++);
      const earlier = ctx.theme.overrideTokens('first', { '--fixture': { light: '#010101', dark: '#101010' } });
      ctx.theme.overrideTokens('second', { '--fixture': { light: '#112233', dark: '#445566' } });
      earlier();
      const { colorScheme } = ctx.theme.getTheme().active;
      ctx.slots.register({ name: 'tool.view.cordis', key: 'self' }, () => {
        const [ticks, setTicks] = React.useState(0);
        const start = () => {
          let count = 0;
          const stop = ctx.interval(() => {
            setTicks(++count);
            if (count === 2) stop();
          }, 20);
          ctx.timeout(() => { void host.call('late'); }, 250);
        };
        return React.createElement('button', { onClick: start }, colorScheme + ' / ' + changes + ' / ' + ticks);
      });
    } };
  ` };
  const loaded = await request(1, 'load', { half, businessDeclaration, theme: { dark: true } });
  assert.equal(loaded.ok, true, JSON.stringify(loaded));
  assert.deepEqual(loaded.waitingFor ?? [], []);
  send({ kind: 'render', key: 'services', owner });
  const rendered = expected => next(message => message.kind === 'frame' && message.key === 'services'
    && nodes(message.tree).some(node => node.text === expected));
  const frame = await rendered('dark / 2 / 0');
  assert.equal(frame.themeTokens['--fixture'], '#445566');
  send({ kind: 'event', key: 'services', node: frame.tree.id, event: 'onClick' });
  await rendered('dark / 2 / 2');
  assert.equal((await request(2, 'retract', owner)).ok, true);

  const witness = { pluginId: 'witness', packageId: 'v2', pluginRunId: 'run2', name: 'Teardown fixture', agentId: 'owner', code: `
    return { inject: ['slots', 'theme', 'timer'], apply(ctx) {
      ctx.slots.register({ name: 'tool.view.cordis', key: 'self' }, () => React.createElement('span', null,
        ctx.theme.getTheme().active.tokens['--fixture'] ?? 'original theme'));
      ctx.timeout(async () => { await host.call('witness'); }, 300);
    } };
  ` };
  assert.equal((await request(3, 'load', { half: witness })).ok, true);
  send({ kind: 'render', key: 'witness', owner: witness });
  await next(message => {
    assert.notEqual(message.method, 'late');
    return message.key === 'witness' && nodes(message.tree).some(node => node.text === 'original theme');
  });
  const afterTeardown = await next(message => message.kind === 'invoke');
  assert.equal(afterTeardown.method, 'witness');
  send({ kind: 'reply', request: afterTeardown.request, ok: true, result: null });
  await close();
});
