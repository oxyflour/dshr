import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { appendFile, mkdir, mkdtemp, readFile, unlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { completedTextHistory } from './session-history-fixture.mjs';

const [installed, oldArg, newArg, oldProbeArg, newProbeArg, report, count = '21',
  sessionCount = '192', turnsPerSession = '0'] = process.argv.slice(2);
assert.ok(newProbeArg, 'pass the locked installation, both CLI binaries, and both resident probes');
const [installation, before, after, beforeProbe, afterProbe] =
  [installed, oldArg, newArg, oldProbeArg, newProbeArg].map(arg => resolve(arg));
const wrapper = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const reverseFirst = process.env.DSHR_CATALOG_REVERSE === '1';
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const size = Number(sessionCount), turns = Number(turnsPerSession);
assert.ok(Number.isSafeInteger(size) && size >= 8);
assert.ok(Number.isSafeInteger(turns) && turns >= 0 && turns <= 1000);
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
async function load(name) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, name === 'cordis' ? '4.1.0' : version);
  return import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
}
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const { Context } = await load('cordis');
const { default: Sessions } = await load('dsh-session');
const persistence = await load('dsh-session-persistence-jsonl');
const { default: Query } = await load('dsh-session-query-sqlite');
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const scratch = await mkdtemp(join(parent, 'dshr-catalog-scale-'));
const workspaces = Array.from({ length: 8 }, (_, i) => join(scratch, '工作区 ' + i));
await Promise.all(workspaces.map(cwd => mkdir(cwd)));
const createdAt = 1795924800000;
const chosen = 'catalog-' + (size >= 16 ? size - 16 : size - 1);
const shortHistory = completedTextHistory(turns), longHistory = turns ? completedTextHistory(1000) : [];

function run(program, command, root, extra = [], errorPattern) {
  const args = [command, '--data-dir', root, ...extra];
  const timed = !errorPattern && wrapper;
  const at = performance.now();
  const proc = spawnSync(timed || program, timed ? [program, ...args] : args, {
    encoding: 'utf8', timeout: 20_000, maxBuffer: 8 * 1024 * 1024,
  });
  const milliseconds = performance.now() - at;
  assert.ifError(proc.error);
  if (errorPattern) {
    assert.equal(proc.status, 1, proc.stderr);
    assert.match(proc.stderr, errorPattern);
    return proc.stderr.trim();
  }
  assert.equal(proc.status, 0, proc.stderr);
  const resource = proc.stderr.split('\n').find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (timed) assert.ok(resource, proc.stderr);
  return { value: JSON.parse(proc.stdout), milliseconds,
    ...(resource ? { tree: JSON.parse(resource.slice('DSHR_PROCESS_TREE '.length)) } : {}) };
}

async function resident(path, root) {
  const child = spawn(path, [root], { stdio: ['pipe', 'pipe', 'inherit'] });
  const exited = once(child, 'exit');
  const timer = setTimeout(() => child.kill(), 120_000);
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  assert.equal((await lines.next()).value, 'ready');
  return {
    async list() {
      child.stdin.write('{"op":"measure-list"}\n');
      const reply = JSON.parse((await lines.next()).value);
      assert.ok(reply.ok, reply.error);
      const { value, milliseconds } = reply.value;
      return { value: value.toSorted((a, b) => b.header.createdAt - a.header.createdAt), milliseconds };
    },
    async close() {
      child.stdin.end();
      const [code] = await exited;
      clearTimeout(timer);
      assert.equal(code, 0);
    },
  };
}

function summary(values) {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(values.length * .50) - 1], p95: sorted[Math.ceil(values.length * .95) - 1] };
}
async function sample(operations, verify) {
  const variants = Object.keys(operations);
  const samples = Object.fromEntries(variants.map(name => [name, []]));
  for (let index = 0; index < trials + 2; index++) {
    const order = index % 2 === Number(reverseFirst) ? variants : variants.toReversed();
    const outputs = {};
    for (const name of order) outputs[name] = await operations[name]();
    verify(outputs);
    if (index < 2) continue;
    for (const [name, { value: _content, ...timing }] of Object.entries(outputs)) samples[name].push(timing);
  }
  return Object.fromEntries(variants.map(name => [name, {
    ...summary(samples[name].map(value => value.milliseconds)),
    samples: samples[name],
  }]));
}

async function corruptAndRestore(root, entries) {
  const selected = entries.find(entry => entry.header.id === chosen);
  const another = entries.find(entry => entry.header.cwd !== selected.header.cwd);
  const path = selected.location.path;
  const target = ['--session', chosen];
  const baseline = () => assert.deepEqual(run(after, 'stat', root, target).value, run(before, 'stat', root, target).value);

  const duplicateDir = join(dirname(dirname(another.location.path)), basename(dirname(path)));
  await mkdir(duplicateDir);
  const duplicate = join(duplicateDir, basename(path));
  await writeFile(duplicate, JSON.stringify({ type: 'session', ...selected.header, cwd: another.header.cwd }) + '\n', { flag: 'wx' });
  for (const [command, args] of [['list', []], ['stat', target], ['history', target]]) {
    const error = /duplicate JSONL session id/;
    assert.equal(run(after, command, root, args, error), run(before, command, root, args, error));
  }
  await unlink(duplicate);

  const mixed = join(dirname(path), 'session.v3.jsonl.zstd');
  await writeFile(mixed, 'fixture', { flag: 'wx' });
  assert.equal(run(after, 'list', root, [], /mixed encodings/), run(before, 'list', root, [], /mixed encodings/));
  await unlink(mixed);

  const flat = join(dirname(dirname(path)), 'retired-flat-layout.jsonl');
  await writeFile(flat, 'fixture', { flag: 'wx' });
  const flatError = /unsupported flat-file session artifact/;
  assert.equal(run(after, 'list', root, [], flatError), run(before, 'list', root, [], flatError));
  await unlink(flat);

  const future = join(dirname(path), 'session.v5.jsonl');
  await writeFile(future, JSON.stringify({ type: 'session', ...selected.header, version: 5 }) + '\n', { flag: 'wx' });
  const listed = run(after, 'list', root).value;
  assert.deepEqual(listed, run(before, 'list', root).value);
  assert.equal(listed.length, size - 1);
  assert.equal(run(after, 'stat', root, target, /requires a newer reader/),
    run(before, 'stat', root, target, /requires a newer reader/));
  await unlink(future);

  const broken = join(dirname(path), 'session.v6.jsonl');
  await writeFile(broken, '{invalid header}\n', { flag: 'wx' });
  assert.equal(run(after, 'stat', root, target).value, null);
  assert.deepEqual(run(after, 'list', root).value, run(before, 'list', root).value);
  await unlink(broken);

  await appendFile(path, '{truncated body');
  baseline();
  const unchangedHeader = run(after, 'stat', root, target).value.header;
  assert.deepEqual(unchangedHeader, selected.header);
  assert.equal(run(after, 'list', root).value.length, size);
  return { duplicateId: true, mixedEncodings: true, flatLayout: true, futureGeneration: true,
    invalidHeader: true, truncatedBody: true };
}

async function measure(compression) {
  const root = join(scratch, compression);
  const context = new Context();
  try {
    await context.plugin(Sessions);
    await context.plugin(persistence.default ?? persistence, { root, compression });
    await context.plugin(Query, { path: ':memory:', openAt: 'never' });
    for (let i = 0; i < size; i++) {
      const id = 'catalog-' + i;
      const handle = await context.sessionPersistence.create({
        id, cwd: workspaces[i % workspaces.length], createdAt: createdAt + i,
        version: 4, isSeeded: false, delegationDepth: 0,
      });
      try {
        const events = id === chosen ? longHistory : shortHistory;
        for (let offset = 0; offset < events.length; offset += 128) {
          await handle.append(events.slice(offset, offset + 128));
        }
        await handle.flush();
      } finally {
        await handle.close();
      }
    }
    const cliFlags = ['--session', chosen];
    const original = ['--persistence', 'dsh', '--dsh-install', installation];
    const same = ({ before, after, dsh }) => {
      assert.deepEqual(after.value, before.value);
      if (dsh) assert.deepEqual(after.value, dsh.value);
    };
    const snapshots = run(before, 'list', root).value;
    assert.equal(snapshots.length, size);
    const coldList = await sample({
      before: () => run(before, 'list', root),
      after: () => run(after, 'list', root),
    }, same);
    const coldPoint = await sample({
      before: () => run(before, 'stat', root, cliFlags),
      after: () => run(after, 'stat', root, cliFlags),
      dsh: () => run(after, 'stat', root, [...cliFlags, ...original]),
    }, same);
    const coldProjection = turns ? await sample({
      before: () => run(before, 'projections', root, cliFlags),
      after: () => run(after, 'projections', root, cliFlags),
      dsh: () => run(after, 'projections', root, [...cliFlags, ...original]),
    }, outputs => {
      same(outputs);
      assert.equal(outputs.after.value.asOfSeq, longHistory.length - 1);
    }) : undefined;
    const old = await resident(beforeProbe, root);
    const current = await resident(afterProbe, root);
    let residentList;
    try {
      residentList = await sample({
        before: () => old.list(),
        after: () => current.list(),
        async dsh() {
          const start = performance.now();
          const value = await context.sessionQuery.listSessions();
          return { value, milliseconds: performance.now() - start };
        },
      }, same);
    } finally {
      await Promise.all([old.close(), current.close()]);
    }
    const coverage = compression === 'none' ? await corruptAndRestore(root, snapshots) : undefined;
    return { compression, coldList, coldPoint, residentList, ...(coldProjection && { coldProjection }), ...(coverage && { coverage }) };
  } finally {
    await context.fiber.dispose();
  }
}
const modes = [];
for (const compression of ['none', 'zstd']) modes.push(await measure(compression));
const sha = async filename => createHash('sha256').update(await readFile(filename)).digest('hex');
const output = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: process.arch, trials, warmups: 2,
  binaries: { before: await sha(before), after: await sha(after) },
  probes: { before: await sha(beforeProbe), after: await sha(afterProbe) },
  workspaces: workspaces.length, sessions: size, processTree: Boolean(wrapper), reverseFirst,
  ...(turns && { histories: { otherTurns: turns, selectedTurns: 1000, selectedEvents: longHistory.length } }),
  modes,
}, null, 2) + '\n';
if (report) await writeFile(resolve(report), output);
else process.stdout.write(output);
