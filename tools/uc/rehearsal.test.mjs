// Integration regression for the first upgrade pair. Run after report.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { cache, registry, verifySource, artifact } from './source.mjs';

const read = name => JSON.parse(readFileSync(join(cache, name + '.json')));
const summary = read('matrix');
const rows = read('changes');
test('pins reject a mismatched commit and tarball digest', () => {
  const wrong = { ...registry.active, commit: registry.candidate.commit, integrity: registry.candidate.integrity };
  assert.throws(() => verifySource(wrong), assert.AssertionError);
  assert.throws(() => artifact(wrong), assert.AssertionError);
  assert.deepEqual(summary.cli, [true, true]);
  assert.deepEqual(summary.context.registry, registry);
});
test('0.3 candidate replaces session provider, changes Remote and retains format', () => {
  assert.equal(rows.find(r => r.subject === 'base:session').op, 'replace');
  assert.ok(rows.some(r => r.subject.endsWith('Remote:DesktopFiles.open') && r.op === 'add'));
  assert.deepEqual(summary.runtime.map(r => r.host), [4, 5]);
  assert.deepEqual(summary.runtime.map(r => r.session), [4, 4]);
  assert.deepEqual(summary.runtime[1].origins, ['subagent', 'side', 'rewind']);
  assert.deepEqual(summary.profiles.map(p => p.headless), [101, 106]);
  assert.equal(summary.guidesAdded, 133);
});
test('both normalized CLI snapshots survive the Rust codec', () => {
  assert.deepEqual(summary.data.results.map(r => [r.records, r.ok]), [[27, true], [27, true]]);
});
test('without evidence no gate can silently pass', () => {
  if (!summary.current) {
    assert.equal(summary.readyForReview, false);
    assert.equal(Object.values(summary.gates).filter(items => items.length > 0).length, 8);
  }
});
