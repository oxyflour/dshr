import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import { bundleHostedClient } from './build-react-approval.mjs';
import { nodes } from './react-test-worker.mjs';

test('stock input and approval roots share one JS runtime without a Desktop Host', { timeout: 15000 }, async t => {
  const directory = await mkdtemp(join(tmpdir(), 'dshr-runtime-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const bundle = join(directory, 'runtime.cjs');
  await bundleHostedClient('react-runtime.mjs', bundle);
  const { createClientRuntime } = createRequire(import.meta.url)(bundle);
  const executable = process.env.DSHR_DESKTOP_DSH || join(process.env.LOCALAPPDATA, 'Programs',
    'DeepSeek Harness', 'DeepSeek Harness.exe');
  const archive = join(dirname(executable), 'resources', 'app.asar');
  const late = Promise.withResolvers();
  const signals = new Map();
  const calls = [];
  const runtime = createClientRuntime(archive, async ({ session, signal }) => {
    signals.set(session, signal);
    if (session === 'old') await late.promise;
    return {
      enabled: new Set(['model-selection', 'permission-presets'].map(key => '@deepseek-ai/dsh-client-ui-' + key)),
      async call(method, args) {
        calls.push({ session, method, args });
        if (method === 'session/modelCatalog') return { ok: true, value: {
          default: { provider: 'fixture', model: 'm1' }, failures: [],
          groups: [{ id: 'fixture', name: 'Fixture', models: [{ id: 'm1', name: session }] }],
        } };
        if (method === 'permissionPresets/catalog') return { ok: true, value: {
          options: [{ value: 'read-only', name: 'Read Only' }, { value: 'workspace-write', name: 'Workspace Write' }],
          defaultOptions: [],
        } };
        if (method === 'commands/execute') return { ok: true, value: { result: { kind: 'success' } } };
        throw new Error(method);
      },
    };
  });
  t.after(runtime.close);
  const open = mode => {
    const frames = [];
    const handle = runtime.open(mode, message => frames.push(message));
    const send = message => handle.receive({ serial: 1, ...message });
    async function find(seat, match) {
      for (let i = 0; i < 100; i++) {
        const error = frames.find(frame => frame.kind === 'error');
        assert(!error, error?.text);
        const target = nodes(frames.findLast(frame => frame.kind === 'frame')?.[seat]).find(match);
        if (target) return target;
        await setImmediate();
      }
      assert.fail('Missing ' + seat + ' in ' + mode);
    }
    return { frames, send, find, close: handle.close };
  };
  const a = open('input');
  const b = open('input');
  const approval = open('approval');
  const show = (client, session, serial = 1) => client.send({
    kind: 'show', serial, session, models: true, permissions: true, height: 320,
    controls: { model: { provider: 'fixture', model: 'm1' }, permission: 'workspace-write' },
  });
  show(a, 'old');
  show(b, 'second');
  show(a, 'first', 2);
  approval.send({ kind: 'show', session: 'second', tool: 'write', reason: 'approval' });
  assert(signals.get('old').aborted);
  late.resolve();
  await a.find('model', node => node.text === 'first');
  await b.find('model', node => node.text === 'second');
  assert(!calls.some(call => call.session === 'old'));
  assert(a.frames.every(frame => frame.serial === 2));
  const labelled = text => node => nodes(node).some(child => child.text === text);
  const trigger = await b.find('permission', node => node.tag === 'button' && labelled('工作区内修改')(node));
  const click = node => b.send({ kind: 'seat', event: 'click', id: node.id });
  click(trigger);
  const item = await b.find('permission', node => node.domRole === 'menuitemradio' && labelled('仅可查看')(node));
  a.close();
  a.close();
  const count = a.frames.length;
  show(a, 'disposed');
  assert(signals.get('first').aborted);
  assert(!signals.get('second').aborted);
  click(item);
  await b.find('permission', node => node.tag === 'button' && labelled('仅可查看')(node));
  assert.deepEqual(calls.filter(c => c.method === 'commands/execute').map(c => [c.session, c.args.agentId, c.args.line]),
    [['second', 'second', '/permission read-only']]);
  assert.equal(a.frames.length, count);
  assert(!signals.has('disposed'));
  const reject = await approval.find('tree', node => node.role === 'button' && labelled('拒绝')(node));
  approval.send({ kind: 'event', event: 'click', element: reject.id });
  await setImmediate();
  assert.equal(approval.frames.find(frame => frame.kind === 'invoke' && frame.service === 'approval' && frame.method === 'decision')?.params.decision, 'rejected');
  runtime.close();
  assert(signals.get('second').aborted);
  assert.throws(() => runtime.open('input', () => {}), /closed/);
});
