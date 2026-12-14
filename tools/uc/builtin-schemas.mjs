// Compare Rust's deferred schemas to registrations from the actual candidate.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cache, root } from './source.mjs';
import { createOfficeHandlers } from '../../crates/plugin-host/src/office.mjs';
import { createTeamHandlers } from '../../crates/plugin-host/src/team.mjs';

const req = createRequire(join(cache, 'rc1/package.json'));
const load = name => {
  const id = '@deepseek-ai/dsh-' + name;
  assert.equal(req(id + '/package.json').version, '0.3.0-rc.1');
  return req(id);
};
const { projectToolSchema } = load('tools');
const snapshot = file => JSON.parse(readFileSync(join(root, 'crates', file), 'utf8'));
const schema = tool => JSON.parse(JSON.stringify(projectToolSchema(tool, false)));
const files = snapshot('plugin-host/src/file-tool-schemas.json');
const todo = snapshot('plugin-host/src/todo-tool-schema.json');
const skill = snapshot('plugin-host/src/skill-tool-schema.json');
const documents = snapshot('agent-core/src/document-schemas.json');

for (const parallel of [true, false]) {
  const rows = [];
  await load('tool-todo').apply({
    sessionProjections: { register() {} }, tools: { register: tool => rows.push(schema(tool)) },
  }, { allowParallelInProgress: parallel, reminder: { enabled: false } });
  assert.deepEqual(rows, [parallel ? todo.parallel : todo.single]);
}

const rows = [];
const ctx = { fs: {}, get() {}, inject() {}, on() {}, effect(fn) { fn(); },
  tools: { register: tool => rows.push(schema(tool)) } };
load('tool-skill').apply(ctx);
assert.deepEqual(rows.splice(0), [skill.schema]);
for (const name of ['tool-fs', 'tool-fs-search']) {
  const plugin = load(name);
  plugin.apply(ctx, { ...plugin.Config({ sampleOverCapGlobResults: false }),
    read: true, write: true, edit: true, readLimit: 2000, applyPatch: false,
    grepMaxMatches: 100, globMaxResults: 100 });
}
assert.deepEqual(rows.map(row => row.name).sort(), ['edit', 'glob', 'grep', 'read', 'write']);
for (const row of rows) {
  const expected = JSON.stringify(files[row.name]).replaceAll('{limit}', row.name === 'read' ? '2000' : '100');
  assert.deepEqual(row, JSON.parse(expected));
}

const plugin = load('tool-document');
const agent = { session: { requestHeader: () => ({ tools: [] }) } };
const events = {};
let registry;
plugin.apply({ on(name, fn) { events[name] = fn; }, effect(fn) { fn(); },
  agents: { list: () => [agent] }, tools: { include(source) { registry = source; } },
}, plugin.Config({}));
assert.deepEqual(registry.getAll(agent), []);
const invoke = (name, isError) => events['tools/result']({ agent, name: 'skill', arguments: { name } }, { isError });
invoke('office-docx', false);
invoke('office', true);
assert.deepEqual(registry.getAll(agent), []);
invoke('office', false);
assert.deepEqual(registry.getAll(agent).map(schema), documents);
assert.deepEqual(registry.getAll({}), []);
console.log('Verified todo, skill, filesystem and document schemas and per-agent document activation.');

// Exercise the same local call-frame factories Rust embeds. Do not execute a
// model program or start a backend Host for the surface comparison.
const adapter = name => readFileSync(join(root, 'crates/plugin-host/src', name + '.mjs'), 'utf8');
const abi = req('@deepseek-ai/cordis');
const frame = Function('abi', adapter('call-frame') + '\nreturn callFrame;')(abi);
const routes = Function(adapter('session-routes') + '\nreturn sessionRoutes;')();
const resolve = name => load(name === 'dsh-tool-executor-native' ? 'tool-registry-native' : name.slice(4));
resolve.registryRelease = true;
const scope = frame().ctx;
const { onSnapshot, installSessionRoute } = routes(resolve, scope, true);
const team = createTeamHandlers(scope, resolve, onSnapshot, installSessionRoute);
try {
  await team.open({ fileOnlyProgram: true, program: true, workspace: root, desktopOffice: {},
    desktopSkill: {}, grants: ['run_code', 'skill', 'document_render'] });
  const result = await team.describe({ generation: 1, events: [],
    header: { type: 'session', version: 4, id: 'probe', createdAt: 1, isSeeded: false },
  }, async op => assert.fail(op));
  assert.deepEqual(result.schemas.map(tool => tool.name), ['run_code']);
  assert.match(result.instructions.join(''), /only tool you can call directly/);
  assert.match(result.instructions.join(''), /body of an async TypeScript function/);
  assert.match(result.instructions.join(''), /skill/);
  assert.doesNotMatch(result.instructions.join(''), /document_render/);
  assert.match(result.officeInstructions.join(''), /document_render/);
  assert.doesNotMatch(result.officeInstructions.join(''), /document_convert|document_recalculate/);
} finally {
  await team.dispose();
}

const owner = frame().ctx;
await owner.plugin(load('session-data').SessionDataService);
await owner.plugin(load('session-projection').default);
const office = createOfficeHandlers(owner, resolve);
try {
  await office.open({ schemas: documents, kit: { outputDirectory: join(cache, 'doc-outputs') } });
  const result = await office.execute({ sessionId: 'probe', outputOwner: 'probe', cwd: root,
    route: {}, tool: {}, name: 'document_convert', callId: 'c1',
    arguments: JSON.stringify({ input: 'missing.docx', format: 'pdf' }),
  }, async (op, args) => {
    if (op === 'office/cancelled') return false;
    assert.equal(op, 'office/stat');
    assert.equal(args.path, 'missing.docx');
    return null;
  });
  assert.equal(result.result.isError, true);
  assert.match(result.result.error.message, /missing.docx.*not found/);
} finally {
  await office.dispose();
}
console.log('Verified PTC tool visibility and document dispatch to the scoped filesystem.');
