import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { appendFile } from 'node:fs/promises';
import { setTimeout as delay } from 'node:timers/promises';

export const inject = ['tools', 'pluginManager', 'sandboxPolicy', 'deepseekLlmApiExtensions'];

export async function apply(ctx, { enabled, trace }) {
  const getTool = () => ctx.tools.definitions().find(tool => tool.name === 'plugin_manager');
  const modelRequest = () => ctx.deepseekLlmApiExtensions.prepare({
    body: Object.freeze({ model: 'deepseek-flash', messages: [] }),
    signal: new AbortController().signal,
  });
  if (enabled) {
    // Loader siblings may still be activating when this fixture first acquires its services.
    for (let attempt = 0; attempt < 200 && (!getTool() || !(await modelRequest()).fields.dsh_plugin_packages); attempt++) {
      await delay(5);
    }
  }

  const tool = getTool();
  const { fields } = await modelRequest();
  if (!enabled) {
    assert.equal(tool, undefined);
    assert.ok(!Object.hasOwn(fields, 'dsh_plugin_packages'));
    await appendFile(trace, JSON.stringify({ toolDisabled: true, inventoryDisabled: true }) + '\n');
    return;
  }

  const target = (await ctx.pluginManager.listPlugins()).find(plugin => plugin.patchId === 'inventory-owner');
  assert.equal(target.enabled, true);
  assert.ok(tool.parameters.properties.action.enum.includes('set_plugin'));
  assert.equal(ctx.sandboxPolicy.resolve({}).mode, 'workspace-write');
  await assert.rejects(tool.execute({ action: 'set_plugin', target: target.entryId, enabled: false }, {
    callId: 'dshr-no-approval',
    signal: new AbortController().signal,
  }), { code: 'SANDBOX_ESCALATION_UNAVAILABLE' });
  assert.equal((await ctx.pluginManager.listPlugins()).find(plugin => plugin.entryId === target.entryId).enabled, true);
  assert.deepEqual(tool.output.schema, { type: 'string' });

  const inventory = fields.dsh_plugin_packages;
  assert.equal(inventory.version, 1);
  assert.deepEqual(inventory.packages.filter(item => item.name === 'dshr-inventory-fixture'), [
    { name: 'dshr-inventory-fixture', version: '1.2.3' },
  ]);
  assert.ok(!inventory.packages.some(item => item.name === 'dshr-inactive-inventory-fixture'));
  assert.ok(inventory.packages.some(item => item.name === '@deepseek-ai/dsh-plugin-package-inventory-deepseek'));
  assert.deepEqual(inventory.packages, [...inventory.packages].sort((left, right) => {
    if (left.name < right.name) return -1;
    if (left.name > right.name) return 1;
    const leftVersion = left.version ?? '';
    const rightVersion = right.version ?? '';
    return leftVersion < rightVersion ? -1 : Number(leftVersion > rightVersion);
  }));
  await appendFile(trace, JSON.stringify({ toolDeclared: true, mutationWithoutApprovalDenied: true,
    profileEntryUnchanged: true, inventoryVersion: inventory.version, ownerIdentityDeduplicated: true,
    inactiveIdentityExcluded: true, inventorySorted: true, packageCount: inventory.packages.length,
    inventorySha256: createHash('sha256').update(JSON.stringify(inventory)).digest('hex'),
    parametersSha256: createHash('sha256').update(JSON.stringify(tool.parameters)).digest('hex') }) + '\n');
  ctx.effect(() => () => appendFile(trace, 'unloaded\n'));
}
