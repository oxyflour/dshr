import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const [install, probe] = process.argv.slice(2);
assert.ok(install && probe, 'pass the locked DSH installation and session-persistence-probe');
const require = createRequire(resolve(install, 'package.json'));
const baseline = require('@deepseek-ai/dsh/package.json').version;
assert.equal(baseline, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session-persistence-jsonl/package.json').version, baseline);
const upstream = (name) => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Context }, { default: SessionStore, SessionId }, persistence] = await Promise.all([
  upstream('cordis'), upstream('dsh-session'), upstream('dsh-session-persistence-jsonl'),
]);

async function original(root, mode, use) {
  const context = new Context();
  try {
    await context.plugin(SessionStore);
    await context.plugin(persistence, { root, compression: mode });
    return await use(context.sessionPersistence);
  } finally {
    await context.fiber.dispose();
  }
}

async function native(root, use) {
  const child = spawn(resolve(probe), [root], { stdio: ['pipe', 'pipe', 'pipe'] });
  const done = once(child, 'exit');
  const deadline = setTimeout(() => child.kill(), 25_000);
  const output = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let stderr = '';
  child.stderr.on('data', (chunk) => { stderr += chunk.toString(); });
  const next = async () => {
    const line = await output.next();
    assert.equal(line.done, false, stderr || 'native probe terminated');
    return line.value;
  };
  const call = async (op, id, fields = {}, expectError) => {
    child.stdin.write(JSON.stringify({ op, id, ...fields }) + '\n');
    const result = JSON.parse(await next());
    assert.equal(result.ok, !expectError, JSON.stringify(result));
    if (expectError && typeof expectError === 'string') assert.equal(result.kind, expectError);
    return result.value;
  };
  try {
    assert.equal(await next(), 'ready');
    await use(call);
  } finally {
    child.stdin.end();
    const [code] = await done;
    clearTimeout(deadline);
    assert.equal(code, 0, stderr);
  }
}

const scratch = await mkdtemp(join(tmpdir(), 'dshr-persistence-life-'));
const cwd = join(scratch, 'workspace 测试');
await mkdir(cwd);
const base = { version: 4, createdAt: 1795924800000, delegationDepth: 0, isSeeded: false, cwd };
const metadata = (id) => ({ ...base, id });
const header = (id) => ({ id, header: { type: 'session', ...metadata(id) } });
const title = (seq, text) => ({ seq, time: base.createdAt + seq, type: 'session/title',
  data: { title: text, source: { kind: 'user' }, messageSeqs: [] } });
const only = (entries, id) => entries.find((entry) => entry.header.id === id);
const absent = (path) => assert.rejects(access(path), { code: 'ENOENT' });
const encode = (value) => value.split('').map((unit) => /^[a-zA-Z0-9_.-]$/.test(unit) ? unit
  : `~${unit.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`).join('');
const directory = (root, id) => join(root,
  `--${encode(cwd.replace(/[\\/:]+/g, '-').replace(/^-+/, '')).slice(0, 251)}--`, encode(id));

try {
  const cases = [];
  for (const mode of ['zstd', 'none']) {
    const root = join(scratch, `data-${mode}`);
    const suffix = mode === 'zstd' ? '.jsonl.zstd' : '.jsonl';
    if (mode === 'none') {
      // An existing plain root makes the native CLI choose the plain encoding.
      await original(root, mode, async (store) => {
        const handle = await store.create(metadata('seed-plain-root'));
        await handle.flush();
        await handle.close();
      });
    }
    await original(root, mode, async (store) => native(root, async (call) => {
      const id = 'pending-未落盘';
      await call('create', id, header(id));
      const nativePending = await call('stat', id);
      // A competing process can independently reserve the same future ID.
      assert.equal(await store.stat(SessionId(id)), undefined);
      const nodePendingHandle = await store.create(metadata(id));
      assert.deepEqual(nativePending, await store.stat(SessionId(id)));
      assert.deepEqual(only(await call('list'), id), nativePending);
      assert.deepEqual(only(await store.list(), id), nativePending);
      assert.deepEqual(await call('read', id), { header: header(id).header, events: [] });
      const nodeReader = await store.open(SessionId(id), 'read');
      try {
        assert.deepEqual((await nodeReader.read()).events, []);
      } finally {
        await nodeReader.close();
      }
      await absent(directory(root, id));
      if (mode === 'zstd') await absent(root);
      await call('create', id, header(id), 'AlreadyExists');
      await call('open', id, {}, 'WouldBlock');
      await call('append', id, { events: [] });
      await call('append', id, { events: [title(1, 'no gap')] }, 'InvalidData');
      await call('append', id, { events: [{ type: 'user/message', seq: 0, time: base.createdAt,
        data: { role: 'user', id: 'message', content: [] }, surfaceOp: 'append' }] }, 'InvalidData');
      await absent(directory(root, id));

      const first = title(0, '由 Rust 首次写入');
      await call('append', id, { events: [first] });
      const nativeDisk = await call('stat', id);
      assert.ok(nativeDisk.sizeBytes > 0);
      assert.ok(nativeDisk.location.path.endsWith(suffix));
      assert.deepEqual(only(await call('list'), id), nativeDisk);
      await assert.rejects(nodePendingHandle.append([title(0, 'should fail')]));
      await nodePendingHandle.close();
      assert.deepEqual(nativeDisk, await store.stat(SessionId(id)));
      let officialReader = await store.open(SessionId(id), 'read');
      try {
        assert.deepEqual((await officialReader.read()).events, [first]);
      } finally {
        await officialReader.close();
      }
      assert.deepEqual((await call('read', id)).events, [first]);
      const localUpdate = title(1, 'Rust 同一实例续写');
      await call('append', id, { events: [localUpdate] });
      assert.deepEqual((await call('read', id)).events, [first, localUpdate]);

      const empty = 'explicit-flush';
      await call('create', empty, header(empty));
      await absent(directory(root, empty));
      await call('flush', empty);
      assert.deepEqual(await call('stat', empty), await store.stat(SessionId(empty)));
      officialReader = await store.open(SessionId(empty), 'read');
      try {
        assert.deepEqual((await officialReader.read()).events, []);
      } finally {
        await officialReader.close();
      }
      await call('close', empty);

      const flushedNative = 'flush-all-rust';
      const flushedOriginal = 'flush-all-original';
      await call('create', flushedNative, header(flushedNative));
      const flushOriginal = await store.create(metadata(flushedOriginal));
      await absent(directory(root, flushedNative));
      await absent(directory(root, flushedOriginal));
      await call('flush-all');
      await store.flush();
      await flushOriginal.close();
      await call('close', flushedNative);
      for (const key of [flushedNative, flushedOriginal]) {
        assert.deepEqual(await call('stat', key), await store.stat(SessionId(key)));
        assert.deepEqual((await call('read', key)).events, []);
      }

      const abandoned = 'abandoned';
      await call('create', abandoned, header(abandoned));
      const abandonedSnapshot = await call('stat', abandoned);
      await call('close', abandoned);
      assert.equal(await call('stat', abandoned), null);
      await absent(directory(root, abandoned));
      const nodeFirst = 'original-wins';
      await call('create', nodeFirst, header(nodeFirst));
      const nodeWriter = await store.create(metadata(nodeFirst));
      const nodeEvent = title(0, '由原版首次写入');
      await nodeWriter.append([nodeEvent]);
      const nodePath = join(directory(root, nodeFirst), 'session.v4' + suffix);
      const bytesBefore = await readFile(nodePath);
      await call('append', nodeFirst, { events: [title(0, 'no overwrite')] }, 'AlreadyExists');
      assert.deepEqual(await readFile(nodePath), bytesBefore);
      await call('close', nodeFirst);
      assert.deepEqual(await call('stat', nodeFirst), await store.stat(SessionId(nodeFirst)));
      await nodeWriter.close();
      assert.equal(await call('open', nodeFirst), 1);
      await call('append', nodeFirst, { events: [title(1, 'Rust 续写')] });
      await call('close', nodeFirst);

      const retry = 'publish-retry';
      await call('create', retry, header(retry));
      const collision = join(directory(root, retry), 'session.v4' + suffix.toUpperCase());
      await mkdir(dirname(collision), { recursive: true });
      await writeFile(collision, 'keep original bytes');
      await call('append', retry, { events: [title(0, 'try again')] }, true);
      const other = 'flush-despite-error';
      await call('create', other, header(other));
      await call('flush-all', undefined, {}, 'Other');
      assert.deepEqual(await call('stat', other), await store.stat(SessionId(other)));
      assert.ok((await call('stat', other)).sizeBytes > 0);
      await call('close', other);
      assert.equal(await readFile(collision, 'utf8'), 'keep original bytes');
      assert.deepEqual(await readdir(dirname(collision)), ['session.v4' + suffix.toUpperCase()]);
      await rm(collision);
      const rejected = await store.create(metadata(retry));
      await assert.rejects(rejected.flush());
      await rejected.close();
      await call('append', retry, { events: [title(0, 'Rust 重试成功')] });
      assert.deepEqual(await call('stat', retry), await store.stat(SessionId(retry)));
      await call('close', retry);

      // Dispose with both a live kernel lease and a pending creator still held.
      await call('create', abandoned, header(abandoned));
      assert.notEqual((await call('stat', abandoned)).revision, abandonedSnapshot.revision);
      assert.deepEqual(await call('dispose'), { registered: false });
      await call('stat', id, {}, 'NotConnected');
      await call('append', id, { events: [title(1, 'disposed')] }, 'NotConnected');
      await absent(directory(root, abandoned));
      const rollback = await store.open(SessionId(id), 'write');
      try {
        const second = title(2, '切回原版续写');
        await rollback.append([second]);
        assert.deepEqual((await rollback.read()).events, [first, localUpdate, second]);
      } finally {
        await rollback.close();
      }
    }));
    cases.push({ mode, pendingHeaderRevisionMatches: true, pendingNoDiskOrCrossProcessVisibility: true,
      duplicateAndSequenceGapRejected: true, backendFlushMaterializesPending: true,
      backendFlushAttemptsEveryWriter: true,
      durableFirstBatchAndEmptyFlush: true,
      pendingCloseDiscards: true, nodeFirstWriteProtected: true, nativeFirstWriteProtected: true,
      nativeAppendInvalidatesReadSnapshot: true,
      failedPublicationPreservesBytesAndRetries: true, cordisDisposeRevokesServiceAndLeases: true,
      originalReopensAndAppendsAfterNative: true });
  }
  console.log(JSON.stringify({ baseline, node: process.version, platform: process.platform, cases }, null, 2));
} finally {
  await rm(scratch, { recursive: true, force: true });
}
