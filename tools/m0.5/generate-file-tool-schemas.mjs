import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

const [installation, output] = process.argv.slice(2);
assert.ok(installation && output, 'pass the locked DSH installation and the output file');
const source = ['scoped-tools.mjs', 'call-frame.mjs', 'executor.mjs', 'executor-protocol.mjs']
  .map(name => readFileSync(new URL('../../crates/plugin-host/src/' + name, import.meta.url), 'utf8'))
  .join('\n');
const adapter = readFileSync(new URL('../../crates/plugin-host/src/files.mjs', import.meta.url), 'utf8');
const mounts = [
  { id: 'system-prompt', config: { personaPrefix: '' } },
  ...['tools', 'tool-executor-native', 'timeout-policy'].map(id => ({ id, config: null })),
];
function activate(sampleOverCapGlobResults) {
  const args = {
    mounts,
    directory: true,
    search: { sampleOverCapGlobResults, globMaxResults: 3456, grepMaxMatches: 4567 },
    file: { read: true, write: true, edit: true, readImage: false, applyPatch: false, readLimit: 5678 },
  };
  const request = JSON.stringify({ protocol: 1, id: 1, operation: 'fs/activate', args: { adapter, settings: args } }) + '\n';
  const child = spawnSync(process.execPath, ['--input-type=module', '-e', source, '--', resolve(installation)],
    { encoding: 'utf8', input: request, timeout: 15000 });
  assert.ifError(child.error);
  assert.equal(child.status, 0, child.stderr);
  const response = JSON.parse(child.stdout);
  assert.equal(response.ok, true, response.error);
  assert.deepEqual(response.result.map(schema => schema.name).sort(), ['edit', 'glob', 'grep', 'read', 'working_directory', 'write']);
  return Object.fromEntries(response.result.map(schema => [schema.name, schema]));
}
const schemas = activate(false);
const sampled = activate(true);
assert.notEqual(sampled.glob.description, schemas.glob.description);
assert.deepEqual({ ...sampled, glob: schemas.glob }, schemas);
schemas.globSampled = sampled.glob;
for (const [name, field, sample, marker] of [
  ['glob', 'description', '3456', '{limit}'],
  ['globSampled', 'description', '3456', '{limit}'],
  ['grep', 'description', '4567', '{limit}'],
]) {
  assert.ok(schemas[name][field].includes(sample));
  schemas[name][field] = schemas[name][field].replace(sample, marker);
}
const limit = schemas.read.parameters.properties.limit;
assert.ok(limit.description.includes('5678'));
limit.description = limit.description.replace('5678', '{limit}');
writeFileSync(output, JSON.stringify({ version: '0.2.2-rc.5', ...schemas }, null, 2) + '\n');
