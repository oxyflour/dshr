import test from 'node:test';
import assert from 'node:assert/strict';
import { createClientContext, createClientInstaller, Service } from './react-client-context.mjs';

test('desktop Client registration resolves only available services and isolated remote endpoints', () => {
  const view = { disposers: [] };
  const ctx = createClientContext({ remote: { job: {} } }, view);
  assert.equal(ctx.get('remote.constructor'), undefined);
  ctx.inject(['missing'], () => assert.fail());
  class Controller extends Service {
    constructor(owner, config) {
      super(owner, 'controller');
      this.session = config;
    }
  }
  ctx.plugin(Controller, 'a');
  let session;
  ctx.plugin({ apply(owner) {
    owner.inject(['remote.job', 'controller'], active => {
      assert.equal(active.get('remote.job'), ctx.remote.job);
      session = active.controller.session;
    });
  } });
  assert.equal(session, 'a');
  assert.throws(() => ctx.provide('controller', {}), /Duplicate/);
  view.disposers[0]();
  assert.equal(ctx.controller, undefined);
  assert.throws(() => ctx.plugin(Controller), /closed/);
});

test('desktop Client unsubscribe and view teardown isolate repeated events', () => {
  const a = createClientContext({});
  const b = createClientContext({});
  const calls = [];
  const listener = value => calls.push(value);
  const stop = a.on('update', listener);
  a.on('update', listener);
  b.on('update', listener);
  stop();
  stop();
  const emit = a.emit;
  emit('update', 1);
  a.dispose();
  emit('update', 2);
  b.emit('update', 3);
  b.dispose();
  assert.deepEqual(calls, [1, 3]);
});

test('failed desktop Client setup unwinds the group once in reverse registration order', () => {
  const ctx = createClientContext({});
  const calls = [];
  ctx.plugin({ apply: () => () => calls.push('provider') });
  assert.throws(() => ctx.plugin({ apply(owner) {
    owner.effect(() => () => calls.push('first'));
    owner.effect(() => () => { calls.push('second'); throw Error('detach'); });
    throw Error('registration');
  } }), error => error.errors[0].message === 'registration' && error.errors[1].errors[0].message === 'detach');
  ctx.dispose();
  assert.deepEqual(calls, ['second', 'first', 'provider']);
});

test('verified input Clients respect profile and feature gates, and mount once per scope', () => {
  const ctx = createClientContext({});
  let count = 0;
  const client = { apply() { count++; } };
  const install = createClientInstaller(ctx, new Map([['commands', client], ['skill', client]]),
    new Set(['@deepseek-ai/dsh-client-ui-commands']));
  assert.equal(install('skill'), false);
  assert.equal(install('commands', false), false);
  assert.equal(count, 0);
  assert.equal(install('commands'), true);
  assert.equal(install('commands'), true);
  assert.equal(count, 1);
  ctx.dispose();
});

test('approval and question handlers retain the request owner and detach on close', async () => {
  const ctx = createClientContext({});
  const stop = ctx.handle('request', async function (value) { return [this.session, value]; });
  assert.deepEqual(await ctx.request('request', { session: 'a' }, 7), ['a', 7]);
  assert.throws(() => ctx.handle('request', () => {}), /Duplicate/);
  stop();
  assert.throws(() => ctx.request('request', {}), /Missing/);
  ctx.handle('request', () => assert.fail());
  ctx.dispose();
  assert.throws(() => ctx.request('request', {}), /closed/);
});
