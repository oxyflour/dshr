import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { arch, cpus, release } from 'node:os';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';

const [installation, executable] = process.argv.slice(2);
assert.ok(installation && executable, 'pass the locked DSH installation and release dshr.exe');
const install = resolve(installation);
const executorSource = (await Promise.all(['scoped-tools.mjs', 'call-frame.mjs', 'executor.mjs', 'executor-protocol.mjs'].map(name =>
  readFile(new URL('../../crates/plugin-host/src/' + name, import.meta.url), 'utf8')))).join('\n');
const dependencies = ['sessions', 'sessionProjections', 'agents'];
const prompt = 'Local fallback from upstream title service';
const warmups = 20;
const trials = 200;

function peer(program, args, direct) {
  const child = spawn(program, args, { stdio: ['pipe', 'pipe', 'inherit'], timeout: 30000 });
  const exit = once(child, 'close');
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let id = 0;
  return {
    async call(operation, args = null) {
      id += 1;
      const request = direct ? { protocol: 1, id, operation, args } : { id, operation, ...args };
      child.stdin.write(`${JSON.stringify(request)}\n`);
      const line = await lines.next();
      assert.equal(line.done, false, operation);
      const reply = JSON.parse(line.value);
      assert.equal(reply.id, id);
      assert.equal(reply.ok, true, reply.error);
      return reply.result;
    },
    async close() {
      if (!child.stdin.destroyed) child.stdin.end();
      assert.deepEqual(await exit, [0, null]);
    },
  };
}

const microseconds = (start) => (performance.now() - start) * 1000;
const originalSamples = [];
const hostedSamples = [];
const original = peer(process.execPath, ['--input-type=module', '-e', executorSource, '--', install], true);
const rust = peer(resolve(executable), ['plugins', install], false);
try {
  assert.deepEqual(await original.call('hello'), { dsh: '0.2.2-rc.5', cordis: '4.1.0' });
  for (const service of dependencies) {
    await original.call('load', { service });
    await rust.call('set-dependency', { service, enabled: true });
  }
  const { generation } = await original.call('activate', {
    config: { fallbackMaxWords: 5, fallbackMaxBytes: 40, maxTitleBytes: 80 },
  });
  await rust.call('connect');
  assert.equal((await rust.call('mount-title')).titleState, 'active');

  async function sample(direct) {
    const start = performance.now();
    const value = direct ? await original.call('probe-title', { prompt, generation })
      : await rust.call('probe-title', { prompt });
    const micros = microseconds(start);
    assert.equal(value.value.title, 'Local fallback from upstream title');
    assert.equal(value.nextCalls, 1);
    assert.equal(value.hooks, 1);
    assert.equal(value.sameStream, true);
    assert.equal(value.requiresLiveObject, true);
    return micros;
  }

  for (let run = 0; run < warmups + trials; run += 1) {
    let direct;
    let hosted;
    if (run % 2 === 0) {
      direct = await sample(true);
      hosted = await sample(false);
    } else {
      hosted = await sample(false);
      direct = await sample(true);
    }
    if (run >= warmups) {
      originalSamples.push(direct);
      hostedSamples.push(hosted);
    }
  }
  await original.call('deactivate', { generation });
  assert.equal((await rust.call('unmount-title')).sessionTitlePublished, false);
} finally {
  await Promise.all([original.close(), rust.close()]);
}

function percentiles(samples) {
  const ordered = samples.toSorted((left, right) => left - right);
  const at = (share) => Number(ordered[Math.ceil(share * ordered.length) - 1].toFixed(1));
  return { p50: at(0.5), p95: at(0.95) };
}
console.log(JSON.stringify({ dsh: '0.2.2-rc.5', cordisNode: '4.1.0', cordisRust: '0.6.1',
  environment: { node: process.version, platform: process.platform, arch: arch(), os: release(), processor: cpus().at(0)?.model },
  workload: { warmups, trials, operations: 'new live Session, fallback title, same synchronous waterfall and object identity check',
    setupExcluded: true, persistenceExcluded: true, transport: 'local NDJSON pipes' },
  microseconds: { directNode: percentiles(originalSamples), rustHosted: percentiles(hostedSamples) },
  samples: { directNode: originalSamples.map((value) => Number(value.toFixed(1))), rustHosted: hostedSamples.map((value) => Number(value.toFixed(1))) },
}, null, 2));
