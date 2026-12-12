import test from 'node:test';
import assert from 'node:assert/strict';
import { createClientContext } from './react-client-context.mjs';
import { Context } from './react-cordis-context.mjs';
import { createSlots, createSlotRenderer } from './react-slots.mjs';

test('scoped desktop registrations notify only their named slot and reveal the previous entry on unload', () => {
  const slots = createSlots(['body']);
  const base = createClientContext({ slots });
  const overlay = createClientContext({ slots });
  const calls = [];
  base.slots.subscribe('body', () => calls.push(slots.get('body', 'item')?.component));
  base.slots.register({ name: 'other' }, 'other');
  base.slots.inject('other', () => assert.fail());
  base.slots.register({ name: 'body', id: 'item' }, 'base');
  overlay.plugin({ apply(ctx) {
    ctx.inject({ slots: true, missing: false }, ({ slots }) =>
      slots.inject('body', function* () {
        yield slots.register({ name: 'body', key: 'item' }, 'overlay');
      }));
  } });
  assert.equal(overlay.slots.entries('body').length, 2);
  overlay.dispose();
  overlay.dispose();
  assert.deepEqual(calls, ['base', 'overlay', 'base']);
  base.dispose();
  assert.equal(slots.entries.length, 0);
  assert.deepEqual(calls, ['base', 'overlay', 'base', undefined]);
});

test('a failed Client cannot leave a partial slot or factory behind', () => {
  const slots = createSlots();
  const ctx = createClientContext({ slots });
  assert.throws(() => ctx.plugin({ apply({ slots }) {
    slots.register({ name: 'body' }, 'orphan');
    slots.registerFactory({ name: 'factory' }, 'orphan');
    throw Error('failed');
  } }), /failed/);
  assert.equal(slots.get('body'), undefined);
  assert.equal(slots.factory('factory'), undefined);
});

test('Cordis registration keeps the business slot boundary and releases subscriptions', async () => {
  const slots = createSlots();
  const ctx = new Context([], {}, new Map());
  const scoped = slots.scope(start => ctx.effect(start), name => name === 'allowed');
  ctx.provide('slots', scoped);
  ctx.inject(['missing'], () => assert.fail());
  ctx.inject({ slots: true, other: false }, owner => {
    owner.get('slots').register({ name: 'allowed', key: 'card' }, 'card');
  });
  assert.throws(() => scoped.register({ name: 'other' }, 'bad'), /Unsupported/);
  assert.throws(() => scoped.registerFactory({ name: 'allowed' }, 'bad'), /unavailable/);
  assert.equal(slots.get('allowed', 'card').component, 'card');
  await ctx.dispose();
  assert.equal(slots.get('allowed'), undefined);
});

test('shared renderer resolves factory, translation, injection, key, fallback and feature gates at render time', () => {
  const slots = createSlots();
  const { renderFactorySlot, renderSlot } = createSlotRenderer((type, props) => ({ type, props }), slots, {
    locale: { bind: ns => key => ns + '/' + key }, bind: () => ({ value: 2 }),
    enabled: (_, key) => key !== 'disabled',
  });
  slots.registerFactory({ name: 'factory' }, 'shell');
  const factory = renderFactorySlot('factory', {});
  const opts = { entryKey: 'item', fallback: 'missing' };
  assert.equal(factory.props.renderSlot('body', {}, opts), 'missing');
  const remove = slots.register({ name: 'body', key: 'item', locale: 'labels' }, 'card');
  const result = renderSlot('body', { value: 1 }, opts);
  assert.equal(result.props.value, 2);
  assert.equal(result.props.t('name'), 'labels/name');
  slots.register({ name: 'body', key: 'disabled' }, 'hidden');
  assert.equal(renderSlot('body', {}, { only: 'disabled' }), null);
  remove();
  assert.equal(factory.props.renderSlot('body', {}, opts), 'missing');
});
