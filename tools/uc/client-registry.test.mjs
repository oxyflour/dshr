import assert from 'node:assert/strict';
import test from 'node:test';
import { declarations } from './client-registry.mjs';
import { contributors, inputClients, workspaceClients } from '../../crates/desktop/compat/react-registry.mjs';
import { createClientContext, createClientGroup } from '../../crates/desktop/compat/react-client-context.mjs';
import { createSlots } from '../../crates/desktop/compat/react-slots.mjs';
import registry from '../../crates/desktop/compat/client-registry-0.3.json' with { type: 'json' };
import index from '../../crates/desktop/compat/desktop-index-0.3.json' with { type: 'json' };

test('all packaged directory members match their bundled digest and unambiguous identity', () => {
  for (const key of ['id', 'name']) assert.equal(new Set(registry.map(row => row[key])).size, registry.length);
  for (const row of registry) {
    assert.equal(row.digest, index.files['dsh/node_modules/' + row.name + '/lib/client.js'].sha256);
    assert(row.grants.every(([, name]) => /^@deepseek-ai\/dsh-[\w-]+$/.test(name)));
  }
  for (const surface of ['settings.general.item', 'plugins.item', 'conversation.input.model']) {
    assert(Object.keys(contributors(slot => slot === surface)).length);
  }
});

test('a new contribution needs no page list, and loses its slot immediately on disable', async () => {
  const row = { name: '@deepseek-ai/dsh-client-ui-future', digest: 'locked',
    ...declarations("const NS='future';const inject=['slots','configForms'];ctx.configForms.get(NS);ctx.slots.inject('settings.general.group.future.item',ready)") };
  assert.deepEqual(row.forms, ['future']);
  assert.deepEqual(row.services, ['slots', 'configForms']);
  const owner = createClientContext({});
  const slots = createSlots(name => name.startsWith('settings.'));
  const pins = contributors(name => name.startsWith('settings.'), [row]);
  const mount = createClientGroup(owner, pins, entries => {
    assert.equal(entries.future.digest, 'locked');
    return new Map([['future', { inject: row.services, apply(ctx) {
      ctx.slots.inject(row.slots[0], () => ctx.slots.register({ name: row.slots[0], id: 'example' }, () => null));
    } }]]);
  });
  await mount([row.name], { slots });
  assert.equal(slots.entries.length, 0);
  await mount([row.name], { slots, configForms: {} });
  assert.equal(slots.entries.length, 1);
  await mount([row.name + '-replacement'], { slots, configForms: {} });
  assert.equal(slots.entries.length, 0);
  owner.dispose();
});

test('input candidates follow the selected identities and declared dependencies', () => {
  const row = { name: 'future', slots: [], services: ['inputTriggers'] };
  assert.deepEqual(inputClients(['future'], [row]), [row]);
  assert.deepEqual(inputClients(['replacement'], [row]), []);
  assert.deepEqual(inputClients(['future'], [{ ...row, services: [] }]), []);
});

test('workspace removes disabled panels without mutating the input snapshot', () => {
  globalThis.dshrClients03 = true;
  try {
    const snapshot = { manager: 7, schedule: { main: 8 }, jobSession: 'a', sidebarSettings: {},
      sidebarNavigation: { plugins: true, schedules: true },
      disabledClients: ['plugin-manager', 'schedule', 'jobs', 'settings-general'].map(k => '@deepseek-ai/dsh-client-ui-' + k) };
    const result = workspaceClients(snapshot);
    for (const key of ['manager', 'schedule', 'jobSession', 'sidebarSettings']) assert.equal(result[key], null);
    assert.deepEqual(result.sidebarNavigation.hidden, ['plugins', 'schedules']);
    assert.equal(snapshot.manager, 7);
    assert.equal(workspaceClients({ ...snapshot, disabledClients: [] }).manager, 7);
  } finally { delete globalThis.dshrClients03; }
});
