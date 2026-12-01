import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const [installDirectory, executable, writerExecutable] = process.argv.slice(2);
assert.ok(installDirectory && executable, 'pass the DSH npm installation and Rust executable');
const rust = resolve(executable);
const require = createRequire(resolve(installDirectory, 'package.json'));
const upstreamVersion = require('@deepseek-ai/dsh/package.json').version;
assert.equal(upstreamVersion, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, upstreamVersion);

const load = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, Session, SessionId, SessionLogOffset },
  { createUserMessage }, persistence] = await Promise.all([
  load('cordis'), load('dsh-session'), load('dsh-llm'), load('dsh-session-persistence-jsonl'),
]);
const root = await mkdtemp(join(tmpdir(), 'dshr-v4-interop-'));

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

const id = SessionId('m04-会话😀');
const header = { id, version: 4, createdAt: 1795924800000, isSeeded: true, delegationDepth: 0,
  cwd: join(root, '项目 alpha') };
const inherited = { type: 'session/title', seq: 0, time: header.createdAt,
  data: { title: '继承标题', messageSeqs: [], source: { kind: 'user' } } };
const session = Session.create(id, [inherited], header, SessionLogOffset(1));
const input = session.append('user/message', createUserMessage({
  content: [{ type: 'text', text: '迁移记录 😀' }], source: { kind: 'user' },
}), { surfaceOp: 'append' });
session.append('session/title', { title: '中文标题', messageSeqs: [input.seq], source: { kind: 'fallback' } });
const expected = session.snapshotEvents();

function inspect(path) {
  return JSON.parse(execFileSync(rust, ['inspect', path], { encoding: 'utf8' }));
}

function assertRejected(path, reason) {
  const result = spawnSync(rust, ['inspect', path], { encoding: 'utf8' });
  assert.ifError(result.error);
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, reason);
}

async function confirmUpstreamRead(directory, compression, events = expected) {
  await usingBackend(directory, compression, async (store) => {
    const reader = await store.open(id, 'read');
    try {
      assert.deepEqual(reader.header, header);
      assert.equal(reader.inheritedEventCount, 1);
      assert.deepEqual((await reader.read()).events, events);
    } finally {
      await reader.close();
    }
  });
}

function runWriter(args, input) {
  const result = spawnSync(resolve(writerExecutable), args, {
    input: input ? JSON.stringify(input) : '', encoding: 'utf8', timeout: 10000,
  });
  assert.ifError(result.error);
  return result;
}

async function confirmWindowsCreate(compression, relativeArtifact) {
  const directory = join(root, `created-${compression}`, 'new-root');
  const encoding = compression === 'none' ? 'jsonl' : compression;
  const other = encoding === 'jsonl' ? 'zstd' : 'jsonl';
  const artifact = join(directory, relativeArtifact);
  const physicalHeader = { type: 'session', ...header };
  const batches = [expected.slice(0, 2), expected.slice(2)];
  const input = [physicalHeader, batches];
  const invalid = runWriter(['create', directory, encoding], [physicalHeader, [expected.slice(1)]]);
  assert.notEqual(invalid.status, 0);
  await assert.rejects(readFile(artifact), { code: 'ENOENT' });

  const creators = Array.from({ length: 2 }, () => {
    const child = spawn(resolve(writerExecutable), ['create', directory, encoding], { stdio: ['pipe', 'ignore', 'ignore'] });
    const finished = once(child, 'close');
    // A losing writer can exit before consuming its input.
    child.stdin.on('error', (failure) => {
      if (failure.code !== 'EPIPE' && failure.code !== 'ECONNRESET') throw failure;
    });
    child.stdin.end(JSON.stringify(input));
    return finished;
  });
  const statuses = await Promise.all(creators);
  assert.equal(statuses.filter(([code]) => code === 0).length, 1);
  await confirmUpstreamRead(directory, compression);
  assert.deepEqual(inspect(artifact).events, expected);
  const bytes = await readFile(artifact);
  for (const attemptEncoding of [encoding, other]) {
    const duplicate = runWriter(['create', directory, attemptEncoding], input);
    assert.notEqual(duplicate.status, 0);
    assert.match(duplicate.stderr, /session generation already exists/);
  }
  assert.deepEqual(await readFile(artifact), bytes);

  const emptyDir = join(root, `empty-${compression}`);
  const emptyHeader = { ...header, isSeeded: false };
  const empty = runWriter(['create', emptyDir, encoding], [{ type: 'session', ...emptyHeader }, []]);
  assert.equal(empty.status, 0, empty.stderr);
  await usingBackend(emptyDir, compression, async (store) => {
    const reader = await store.open(id, 'read');
    try {
      assert.deepEqual(reader.header, emptyHeader);
      assert.deepEqual((await reader.read()).events, []);
    } finally {
      await reader.close();
    }
  });

  const oldDir = join(root, `create-over-history-${compression}`, dirname(relativeArtifact));
  await mkdir(oldDir, { recursive: true });
  const history = join(oldDir, 'session.v3.jsonl');
  const sentinel = Buffer.from('historical artifact');
  await writeFile(history, sentinel);
  const old = runWriter(['create', join(root, `create-over-history-${compression}`), encoding], input);
  assert.notEqual(old.status, 0);
  assert.match(old.stderr, /session generation already exists/);
  assert.deepEqual(await readFile(history), sentinel);
}

async function confirmWindowsWriter(directory, compression, path) {
  const rustEvent = { ...expected.at(-1), seq: expected.length,
    data: { ...expected.at(-1).data, title: 'Rust 续写' } };
  await usingBackend(directory, compression, async (store) => {
    const upstreamWriter = await store.open(id, 'write');
    try {
      const attempted = runWriter(['append', path], [rustEvent]);
      assert.notEqual(attempted.status, 0);
      assert.match(attempted.stderr, /session already has a writer/);
    } finally {
      await upstreamWriter.close();
    }

    const holder = spawn(resolve(writerExecutable), ['hold', path], { stdio: ['pipe', 'pipe', 'inherit'] });
    const exit = once(holder, 'close');
    const lines = createInterface({ input: holder.stdout });
    try {
      const [marker] = await Promise.race([once(lines, 'line'), exit]);
      assert.equal(marker, 'locked');
      await assert.rejects(store.open(id, 'write'), { name: 'SessionAlreadyOwnedError' });
      const reader = await store.open(id, 'read');
      try {
        assert.deepEqual((await reader.read()).events, expected);
      } finally {
        await reader.close();
      }
    } finally {
      holder.stdin.end();
      lines.close();
      const [status] = await exit;
      assert.equal(status, 0);
    }

  });

  const before = await readFile(path);
  const invalidAppend = runWriter(['append', path], [rustEvent, { ...rustEvent, seq: rustEvent.seq + 2 }]);
  assert.notEqual(invalidAppend.status, 0);
  assert.match(invalidAppend.stderr, /invalid event envelope/);
  assert.deepEqual(await readFile(path), before);

  const append = runWriter(['append', path], [rustEvent]);
  assert.equal(append.status, 0, append.stderr);
  const after = await readFile(path);
  assert.ok(after.length > before.length);
  assert.deepEqual(after.subarray(0, before.length), before);
  await confirmUpstreamRead(directory, compression, [...expected, rustEvent]);

  const upstreamEvent = { ...rustEvent, seq: rustEvent.seq + 1,
    data: { ...rustEvent.data, title: 'DSH 再续写' } };
  await usingBackend(directory, compression, async (store) => {
    const nextWriter = await store.open(id, 'write');
    try {
      await nextWriter.append([upstreamEvent]);
    } finally {
      await nextWriter.close();
    }
  });
  assert.deepEqual(inspect(path).events, [...expected, rustEvent, upstreamEvent]);
}

const verified = [];
for (const compression of ['none', 'zstd']) {
  const source = join(root, `node-${compression}`);
  const path = await usingBackend(source, compression, async (store) => {
    const writer = await store.create(header, { inheritedEventCount: 1 });
    try {
      await writer.append(expected.slice(0, 2));
      await writer.flush();
      await writer.append(expected.slice(2));
      await writer.flush();
    } finally {
      await writer.close();
    }
    return (await store.stat(id)).location.path;
  });
  await confirmUpstreamRead(source, compression);
  const initial = inspect(path);
  assert.deepEqual(initial.header, { type: 'session', ...header });
  assert.deepEqual(initial.events, expected);
  assert.equal(initial.tail, 'complete');

  const bytes = await readFile(path);
  const torn = join(root, `torn-${basename(path)}`);
  const tornBytes = compression === 'zstd'
    ? bytes.subarray(0, bytes.length - 2)
    : Buffer.concat([bytes, Buffer.from('{"type":"user/message"')]);
  await writeFile(torn, tornBytes);
  const recovered = inspect(torn);
  assert.deepEqual(recovered.events, expected);
  assert.equal(recovered.tail, compression === 'zstd' ? 'incomplete-frame' : 'incomplete-record');

  const corrupt = join(root, `corrupt-${basename(path)}`);
  if (compression === 'zstd') {
    const damaged = Buffer.from(bytes);
    damaged[damaged.length - 1] ^= 1;
    await writeFile(corrupt, damaged);
    assertRejected(corrupt, /invalid Zstandard frame/);
  } else {
    await writeFile(corrupt, Buffer.concat([bytes, Buffer.from('{"seq":99}\n')]));
    assertRejected(corrupt, /invalid event envelope/);
  }

  const targetCompression = compression === 'zstd' ? 'none' : 'zstd';
  const target = join(root, `rust-${targetCompression}`);
  const dir = join(target, dirname(relative(source, path)));
  const output = join(dir, targetCompression === 'zstd' ? 'session.v4.jsonl.zstd' : 'session.v4.jsonl');
  await mkdir(dir, { recursive: true });
  await writeFile(output, execFileSync(rust, [
    'transcode', targetCompression === 'zstd' ? 'zstd' : 'jsonl', torn,
  ]));
  await confirmUpstreamRead(target, targetCompression);
  if (writerExecutable) {
    const tornDirectory = join(root, `write-torn-${compression}`);
    await mkdir(tornDirectory);
    const tornArtifact = join(tornDirectory, basename(path));
    await writeFile(tornArtifact, tornBytes);
    const attempted = runWriter(['hold', tornArtifact]);
    assert.notEqual(attempted.status, 0);
    assert.match(attempted.stderr, /incomplete tail; repair required/);
    assert.deepEqual(await readFile(tornArtifact), tornBytes);
    await confirmWindowsWriter(source, compression, path);
    await confirmWindowsCreate(compression, relative(source, path));
  }
  verified.push({ upstreamEncoding: compression, rustEncoding: targetCompression,
    events: expected.length, inheritedEvents: 1, tail: recovered.tail, corruptionRejected: true });
}

const otherVersion = join(root, 'future.jsonl');
await writeFile(otherVersion, `${JSON.stringify({ type: 'session', ...header, version: 5 })}\n`);
assertRejected(otherVersion, /session format v5 requires a different reader/);
const evidence = { upstreamVersion, verified, futureVersionRejected: true };
if (writerExecutable) {
  evidence.windowsLease = {
    rustRefusesUpstreamWriter: true,
    upstreamRefusesRustWriter: true,
    readerUnblocked: true,
    upstreamReacquiresAfterRelease: true,
  };
  evidence.windowsAppend = {
    encodings: ['none', 'zstd'],
    rejectsIncompleteTail: true,
    rejectsInvalidBatchWithoutModifyingFile: true,
    preservesOriginalBytes: true,
    upstreamReopensAndAppends: true,
  };
  evidence.windowsCreate = {
    upstreamReadsInitialBatchAndEmptySession: true,
    singleWinnerWhenCreatorsRace: true,
    refusesExistingOppositeEncodingAndLegacyArtifacts: true,
    invalidBatchLeavesNoArtifact: true,
    unicodeLayoutMatchesUpstream: true,
  };
}
console.log(JSON.stringify(evidence, null, 2));
