import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { completedTextHistory, withDshHistory } from '../m0.5/session-history-fixture.mjs';

const [startupReport, persistenceProbe, requestedPairs = '20'] = process.argv.slice(2);
const { fixturePath, fixture } = JSON.parse(readFileSync(startupReport, 'utf8'));
const { sessionId, turns, events: eventCount } = fixture;
const pairs = Number(requestedPairs);
assert.ok(Number.isSafeInteger(pairs) && pairs >= 3);
const root = resolve(fixturePath);
const nodeModules = join(process.resourcesPath, 'app.asar', 'dsh');
const nativeRoot = join(root, 'native', 'sessions');
const officialRoot = join(root, 'original', 'sessions');
const expectedEvents = completedTextHistory(turns);

function summarize(samples) {
  const points = [...samples].sort((a, b) => a - b);
  const middle = (points.length - 1) / 2;
  return {
    median: (points[Math.floor(middle)] + points[Math.ceil(middle)]) / 2,
    p95: points[Math.ceil(points.length * 0.95) - 1],
  };
}

const native = spawn(resolve(persistenceProbe), [nativeRoot], { windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] });
const exited = once(native, 'exit');
const timeout = setTimeout(() => native.kill(), 45000);
const lines = createInterface({ input: native.stdout })[Symbol.asyncIterator]();
async function nativeCall(op) {
  native.stdin.write(JSON.stringify({ op, id: sessionId }) + '\n');
  const frame = await lines.next();
  assert.ok(!frame.done, 'native persistence process closed early');
  const result = JSON.parse(frame.value);
  assert.ok(result.ok, result.error);
  return result.value;
}

try {
  assert.equal((await lines.next()).value, 'ready');
  const baseline = await nativeCall('read');
  assert.deepEqual(baseline.events, expectedEvents);
  const samples = { native: [], official: [] };
  await withDshHistory(nodeModules, officialRoot, 'zstd', async store => {
    async function read() {
      const handle = await store.open(sessionId, 'read');
      try {
        return { header: { type: 'session', ...handle.header }, events: (await handle.read()).events };
      } finally {
        await handle.close();
      }
    }
    assert.deepEqual(await read(), baseline);
    for (let pair = 0; pair <= pairs; pair++) {
      const order = pair % 2 === 0 ? ['native', 'official'] : ['official', 'native'];
      for (const engine of order) {
        let elapsed;
        if (engine === 'native') {
          const result = await nativeCall('measure-read');
          assert.equal(result.events, eventCount);
          elapsed = result.milliseconds;
        } else {
          const start = performance.now();
          const result = await read();
          elapsed = performance.now() - start;
          assert.equal(result.events.length, eventCount);
        }
        if (pair > 0) samples[engine].push(elapsed);
      }
    }
    assert.deepEqual(await read(), baseline);
  });
  assert.deepEqual(await nativeCall('read'), baseline);
  console.log(JSON.stringify({ metric: 'resident persistence reader opens, decodes and returns a complete durable session',
    fixture, fixturePath, identicalHeaderAndEvents: true, samplesMs: samples,
    summaryMs: { native: summarize(samples.native), official: summarize(samples.official) } }, null, 2));
} finally {
  native.stdin.end();
  const [code] = await exited;
  clearTimeout(timeout);
  assert.equal(code, 0);
}
