import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, rm, stat } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [install, cli, probe, count = '20', workerMode, workerId] = process.argv.slice(2);
assert.ok(install && cli && probe, 'pass the locked DSH installation, dshr, and session-persistence-probe');
const require = createRequire(resolve(install, 'package.json'));
const baseline = require('@deepseek-ai/dsh/package.json').version;
assert.equal(baseline, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, baseline);
const backend = (root, mode, use) => withDshHistory(install, root, mode, use);

async function history(store, id) {
  const handle = await store.open(id, 'read');
  try {
    return { header: { type: 'session', ...handle.header }, events: (await handle.read()).events, tail: 'complete' };
  } finally {
    await handle.close();
  }
}

if (cli === '--original') {
  const response = await backend(probe, workerMode, (store) => history(store, workerId));
  process.stdout.write(JSON.stringify(response) + '\n', () => process.exit(0));
  await new Promise(() => {});
}

const pairs = Number(count);
assert.ok(Number.isSafeInteger(pairs) && pairs >= 1);
const scratch = await mkdtemp(join(tmpdir(), 'dshr-history-bench-'));
const workspace = join(scratch, 'history workspace');
await mkdir(workspace);
const time = historyTime;
const turns = 1000;
const id = 'history-benchmark';
const events = completedTextHistory(turns);

const display = (sample) => {
  const sorted = [...sample].sort((a, b) => a - b);
  return {
    p50: (sorted[Math.floor((sorted.length - 1) / 2)] + sorted[Math.floor(sorted.length / 2)]) / 2,
    p95: sorted[Math.ceil(sorted.length * 0.95) - 1],
  };
};
const freshSamples = () => ({ rust: [], original: [] });
const summary = (samples) => ({ rust: display(samples.rust), original: display(samples.original) });

async function compareCold(root, mode, expected) {
  function timed(engine) {
    const start = performance.now();
    const result = engine === 'rust'
      ? spawnSync(resolve(cli), ['history', '--data-dir', root, '--session', id], {
        encoding: 'utf8', timeout: 20_000, maxBuffer: 24 * 1024 * 1024,
      })
      : spawnSync(process.execPath, [fileURLToPath(import.meta.url), resolve(install), '--original', root, '0', mode, id], {
        encoding: 'utf8', timeout: 20_000, maxBuffer: 24 * 1024 * 1024,
      });
    const ms = performance.now() - start;
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(JSON.parse(result.stdout), expected);
    return ms;
  }
  const samples = freshSamples();
  for (let i = -1; i < pairs; i++) {
    for (const engine of i % 2 === 0 ? ['rust', 'original'] : ['original', 'rust']) {
      const elapsed = timed(engine);
      if (i >= 0) samples[engine].push(elapsed);
    }
  }
  return { samples, summary: summary(samples) };
}

async function compareResident(root, mode, expected) {
  const child = spawn(resolve(probe), [root], { stdio: ['pipe', 'pipe', 'inherit'] });
  const done = once(child, 'exit');
  const deadline = setTimeout(() => child.kill(), 45_000);
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const call = async (op) => {
    child.stdin.write(JSON.stringify({ op, id }) + '\n');
    const answer = JSON.parse((await lines.next()).value);
    assert.ok(answer.ok, answer.error);
    return answer.value;
  };
  try {
    assert.equal((await lines.next()).value, 'ready');
    const rust = await call('read');
    assert.deepEqual(rust, { header: expected.header, events: expected.events });
    return await backend(root, mode, async (store) => {
      const samples = freshSamples();
      for (let i = -1; i < pairs; i++) {
        for (const engine of i % 2 === 0 ? ['rust', 'original'] : ['original', 'rust']) {
          let elapsed;
          if (engine === 'rust') {
            const sample = await call('measure-read');
            assert.equal(sample.events, expected.events.length);
            elapsed = sample.milliseconds;
          } else {
            const start = performance.now();
            const actual = await history(store, id);
            elapsed = performance.now() - start;
            assert.equal(actual.events.length, expected.events.length);
            if (i === -1) assert.deepEqual(actual, expected);
          }
          if (i >= 0) samples[engine].push(elapsed);
        }
      }
      // An append from a separate provider changes the log while both
      // readers are still resident. Both must see the new durable revision.
      await backend(root, mode, async (writer) => {
        const handle = await writer.open(id, 'write');
        try {
          await handle.append([{ seq: events.length, time: time + events.length, type: 'session/title',
            data: { title: '新版本', source: { kind: 'user' }, messageSeqs: [] } }]);
        } finally {
          await handle.close();
        }
      });
      const external = await history(store, id);
      assert.equal(external.events.length, expected.events.length + 1);
      assert.deepEqual(await call('read'), { header: external.header, events: external.events });
      return { samples, summary: summary(samples), sawAnotherProvidersAppend: true };
    });
  } finally {
    child.stdin.end();
    const [code] = await done;
    clearTimeout(deadline);
    assert.equal(code, 0);
  }
}

try {
  const results = [];
  for (const mode of ['none', 'zstd']) {
    const root = join(scratch, mode);
    const artifact = await backend(root, mode, async (store) => {
      await writeHistory(store, id, workspace, events);
      const snapshot = await store.stat(id);
      return { path: snapshot.location.path, expected: await history(store, id) };
    });
    const sizeBytes = (await stat(artifact.path)).size;
    const cold = await compareCold(root, mode, artifact.expected);
    const resident = await compareResident(root, mode, artifact.expected);
    results.push({ mode, sizeBytes, cold, resident });
  }
  console.log(JSON.stringify({ baseline, node: process.version, platform: process.platform, arch: process.arch,
    pairs, turns, events: events.length,
    scope: { cold: 'fresh process, original-format restore, matching JSON output, and exit',
      resident: 'in-process history read with unchanged data and revision, no JSON serialization or IPC' },
    results }, null, 2));
} finally {
  await rm(scratch, { recursive: true, force: true });
}
