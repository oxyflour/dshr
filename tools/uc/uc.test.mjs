import test from 'node:test';
import assert from 'node:assert/strict';
import { compose, contracts, patch } from './snapshot.mjs';
import { changes, consumers, impact } from './impact.mjs';
import { binding, differential, evaluate, scenarios } from './gates.mjs';
import { digest } from './source.mjs';

test('conditional expressions remain inert and config is replaced as a unit', () => {
  const base = patch('- insert:\n    - id: x\n      disabled: !!js "process.exit(3)"\n      config: {a: 1}');
  const result = compose(base, patch('- id: x\n  config: {b: 2}'));
  assert.deepEqual(result.x, { id: 'x', disabled: { expression: 'process.exit(3)' }, config: { b: 2 } });
  assert.throws(() => compose(base, base));
  assert.throws(() => compose([{ id: 'missing' }]));
  assert.throws(() => patch('- id: a\n  id: b'));
});

test('interface members, registrations and dynamic names', () => {
  const obs = contracts('test.ts', 'interface Remote { open(x:string):void } ctx.emit("test"); ctx.on(expr)');
  assert.deepEqual(obs['member:Remote.open'], ['open(x:string):void']);
  assert.ok(obs['emit:test'] && obs['on:<dynamic>']);
  const methods = contracts('test.ts', 'class Files { static inject = ["fs"]; @Remote open(x: string) { return x } }');
  assert.deepEqual(methods['Remote:Files.open'], ['@Remote open(x: string)']);
  assert.ok(methods['inject:Files']);
});

test('same ID replacement, reorder, removal, opaque implementation change', () => {
  const s = { runtime: {}, files: { 'other.ts': 'a' }, guides: {}, packages: {}, api: {},
    profiles: { base: { session: { name: 'old' }, x: {}, y: {} } } };
  const rows = changes(s, { ...s, files: { 'other.ts': 'b' }, profiles: { base: { y: {}, session: { name: 'new' } } } });
  assert.equal(rows.find(r => r.subject === 'base:session').op, 'replace');
  assert.ok(rows.some(r => r.subject === 'order:base'));
  assert.ok(rows.some(r => r.op === 'remove'));
  assert.equal(rows.find(r => r.subject === 'files:other.ts').risk, 'Unknown');
});

test('consumer cycles terminate, persistence propagates to client', () => {
  const get = consumers({ packages: { a: { name: 'a', dependencies: { b: '*' } },
    b: { name: 'b', peerDependencies: { a: '*' } }, c: { name: 'c', optionalDependencies: { b: '*' } } } });
  assert.deepEqual(get('a'), ['b', 'c']);
  assert.ok(impact('session-persistence-jsonl').affected.includes('client'));
});

const id = digest('test');
function traces(actions) {
  return Object.fromEntries(['officialActive', 'officialCandidate', 'localActive', 'localCandidate'].map(role =>
    [role, { binary: id, steps: actions.map(action => ({ action, events: ['a', 'b'], effects: [], result: 1 })) }]));
}
test('four-way comparison retains order, duplicate effects and missing runs', () => {
  const input = ['send'];
  const t = traces(input);
  t.officialCandidate.steps[0].events.reverse();
  assert.equal(differential(input, t).status, 'different');
  t.localCandidate.steps[0].events.reverse();
  assert.equal(differential(input, t).status, 'matched');
  assert.ok(differential(input, t).upstreamChanged);
  t.localCandidate.steps[0].effects.push('write', 'write');
  assert.equal(differential(input, t).status, 'different');
  delete t.localActive;
  assert.equal(differential(input, t).status, 'incomplete');
});

test('missing, stale, failed, and over-budget evidence blocks promotion', () => {
  const context = { worktree: 'v1' };
  const evidence = { binding: binding(context), traces: {} };
  const run = () => evaluate(context, evidence, [], { results: [{ ok: true }, { ok: true }] }, [true, true]);
  assert.equal(run().readyForReview, false);
  for (const [key, input] of Object.entries(scenarios)) evidence.traces[key] = traces(input);
  const samples = Object.fromEntries(Object.keys(traces([])).map(role => [role, [1, 2, 3]]));
  for (const [gate, missing] of Object.entries(run().gates))
    evidence[gate] = Object.fromEntries(missing.map(key => [key, { passed: true, report: id, samples, budget: 3 }]));
  assert.ok(run().readyForReview);
  evidence.G7.memory.budget = 2;
  assert.deepEqual(run().gates.G7, ['memory']);
  evidence.G6.coreOwnership.passed = false;
  assert.ok(run().gates.G6.includes('coreOwnership'));
  context.worktree = 'v2';
  assert.equal(run().current, false);
  assert.equal(run().diff['tool.cancel'].status, 'missing');
});
