import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, stat } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { arch, cpus, platform, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { pathToFileURL } from 'node:url';

const [installDirectory, executable] = process.argv.slice(2);
assert.ok(installDirectory && executable, 'pass the locked DSH npm directory and release writer probe');
const rust = resolve(executable);
const require = createRequire(resolve(installDirectory, 'package.json'));
const upstreamVersion = require('@deepseek-ai/dsh/package.json').version;
assert.equal(upstreamVersion, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, upstreamVersion);
const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, { createUserMessage }, persistence] = await Promise.all([
  load('cordis'), load('dsh-session'), load('dsh-llm'), load('dsh-session-persistence-jsonl'),
]);

async function usingBackend(directory, compression, run) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root: directory, compression });
    return await run(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

const root = await mkdtemp(join(tmpdir(), 'dshr-log-bench-'));
const batchSize = 8;
const batchCount = 128;
const warmups = 2;
const trials = 9;
const id = SessionId('bench-1k');
const header = { id, version: 4, createdAt: 1795924800000, isSeeded: false, delegationDepth: 0 };
const events = Array.from({ length: batchSize * batchCount }, (_, seq) => ({
  type: 'user/message', seq, time: header.createdAt + seq, surfaceOp: 'append',
  data: createUserMessage({
    source: { kind: 'user' },
    content: [{ type: 'text', text: `检查会话日志 ${seq}\n${'event payload '.repeat(22)}` }],
  }),
}));
const batches = Array.from({ length: batchCount }, (_, index) => events.slice(index * batchSize, (index + 1) * batchSize));
const input = JSON.stringify([{ type: 'session', ...header }, batches]);

function runRust(args, stdin) {
  return JSON.parse(execFileSync(rust, args, { input: stdin, encoding: 'utf8', timeout: 30000 }));
}

async function writeUpstream(directory, compression) {
  return usingBackend(directory, compression, async (store) => {
    const start = performance.now();
    const writer = await store.create(header);
    try {
      for (const batch of batches) await writer.append(batch);
    } finally {
      await writer.close();
    }
    const milliseconds = performance.now() - start;
    return { milliseconds, path: (await store.stat(id)).location.path };
  });
}

async function readUpstream(directory, compression, verifyAll = false) {
  return usingBackend(directory, compression, async (store) => {
    const start = performance.now();
    const reader = await store.open(id, 'read');
    try {
      const result = await reader.read();
      const milliseconds = performance.now() - start;
      assert.equal(result.events.length, events.length);
      assert.deepEqual(result.events.at(-1), events.at(-1));
      if (verifyAll) assert.deepEqual(result.events, events);
      return milliseconds;
    } finally {
      await reader.close();
    }
  });
}

const samples = {};
for (const compression of ['none', 'zstd']) {
  const encoding = compression === 'none' ? 'jsonl' : compression;
  const results = [];
  for (let run = 0; run < warmups + trials; run += 1) {
    const upstreamDir = join(root, `dsh-${encoding}-${run}`);
    const rustDir = join(root, `rust-${encoding}-${run}`);
    await Promise.all([mkdir(upstreamDir), mkdir(rustDir)]);
    const writeRust = () => runRust(['create', rustDir, encoding], input).milliseconds;
    let upstream;
    let rustWrite;
    if (run % 2 === 0) {
      upstream = await writeUpstream(upstreamDir, compression);
      rustWrite = writeRust();
    } else {
      rustWrite = writeRust();
      upstream = await writeUpstream(upstreamDir, compression);
    }
    const readRust = () => {
      const result = runRust(['read', upstream.path, encoding]);
      assert.equal(result.events, events.length);
      assert.equal(result.tail, 'complete');
      return result.milliseconds;
    };
    let dshRead;
    let rustRead;
    if (run % 2 === 0) {
      dshRead = await readUpstream(upstreamDir, compression);
      rustRead = readRust();
    } else {
      rustRead = readRust();
      dshRead = await readUpstream(upstreamDir, compression);
    }
    if (run === warmups) await readUpstream(rustDir, compression, true);
    if (run >= warmups) {
      results.push({ dshWrite: upstream.milliseconds, rustWrite, dshRead, rustRead,
        upstreamBytes: (await stat(upstream.path)).size });
    }
  }
  samples[encoding] = results;
}

const median = (values) => values.toSorted((a, b) => a - b)[Math.floor(values.length / 2)];
const keys = ['dshWrite', 'rustWrite', 'dshRead', 'rustRead'];
const mediansMs = Object.fromEntries(Object.entries(samples).map(([encoding, runs]) => [encoding,
  Object.fromEntries(keys.map((key) => [key, median(runs.map((run) => run[key]))])),
]));
console.log(JSON.stringify({
  upstreamVersion,
  environment: { platform: platform(), arch: arch(), release: release(), node: process.version,
    processor: cpus().at(0)?.model },
  workload: { events: events.length, batchSize, batchCount, warmups, trials },
  columns: {
    write: 'create and durably append all batches, including close; excludes runtime start and input parsing',
    read: 'open and read the same freshly written upstream artifact in a fresh backend; OS file cache is warm',
    runtimeScope: 'DSH persistence service and Rust physical file layer; both exclude Agent Core, model, and tools',
  },
  mediansMs,
  samplesMs: samples,
}, null, 2));
