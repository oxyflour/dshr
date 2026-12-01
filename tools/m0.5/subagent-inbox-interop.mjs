import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer, searchFile, searchLine, lastSearchLine, toolScenarios, toolText } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installation, executable, report, trialArg = '0', mode = 'resume'] = process.argv.slice(2);
assert.ok(installation && executable && report);
const install = resolve(installation), cli = resolve(executable);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-headless', 'dsh-agent-loop', 'dsh-subagent', 'dsh-subagent-spawn-in-process', 'dsh-tool-subagent']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const trials = Number(trialArg);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
assert.ok(['resume', 'spawn', 'fork'].includes(mode));
if (mode === 'fork') assert.equal(require('@deepseek-ai/dsh-subagent-fork-in-process/package.json').version, version);
const depot = await mkdtemp(join(tmpdir(), 'dshr-subagent-inbox-'));
const workspace = join(depot, 'workspace'), home = join(depot, 'home');
await mkdir(workspace);
const childCwd = join(workspace, 'child-folder');
await mkdir(childCwd);
await mkdir(join(depot, 'outside'));
await writeFile(join(childCwd, searchFile), `Child fixture\n${searchLine}\n${lastSearchLine}\n`);
const childRead = toolScenarios['read-chain'][0];
const childWrite = { ...toolScenarios.mutations[0], args: { file_path: 'child-write.txt', content: 'fixture only',
  sandbox_permissions: 'workspace-write', justification: 'Write an isolated local fixture.' } };
const originalCli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const rootTask = 'Delegate the self-contained fixture and report its result.';
const childTask = 'Read the private fixture input and say the given answer.';
const childAnswer = 'CHILD_FINISHED_WITH_THE_FIXTURE_中文';
const rootInterim = 'The delegate is still working.';
const rootDone = 'The delegate completed the fixture.';
const stepNote = 'Persisted next-step note.';
const backlog = 'Persisted next-turn user input.';
const resumeTask = 'Make the new user request last.';
const afterDrain = 'Verify the drained messages do not replay.';
const resumeAfterFailure = 'Finish after the rejected first checkpoint.';
const labels = new Map([
  [childAnswer, 'received-child'], [backlog, 'received-backlog'], [resumeTask, 'received-new-task'],
  [afterDrain, 'received-after-drain'], [resumeAfterFailure, 'received-recovery-task'],
]);
const call = { name: mode === 'fork' ? 'subagent_fork' : 'subagent', id: 'tool_fixture_subagent',
  args: { name: 'check-child', description: 'Run fixture delegate', prompt: childTask }, property: 'prompt',
  text: 'started subagent check-child' };
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const boundaryEvents = rows => rows.filter(row => row.type === 'status' && ['turn_start', 'turn_end'].includes(row.phase));
const parts = body => body.messages.flatMap(row => row.content);
const textParts = body => parts(body).flatMap(block => block.type === 'text' ? [block.text] : []);
function replyWith(body, expected, answer) {
  return messagesAnswer(body, 'text', workspace, false, expected)
    .replace(JSON.stringify(chunks[0]), JSON.stringify(answer)).replace(JSON.stringify(chunks[1]), '""');
}
let current;
const server = createServer(async (request, reply) => {
  const active = current;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.method, 'POST');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const buffers = [];
    for await (const bytes of request) buffers.push(bytes);
    const wire = Buffer.concat(buffers);
    const body = JSON.parse(wire), all = textParts(body);
    const joined = all.join('\n');
    const activeChild = active.createChild && joined.includes(childTask) && !joined.includes(rootTask);
    let response;
    if (activeChild) {
      assert.ok(!joined.includes(rootInterim));
      if (mode === 'fork') {
        assert.equal(joined.includes(afterDrain), active.previousTurns > 0);
        assert.equal(joined.includes(labels.get(afterDrain)), active.previousTurns > 0);
        assert.ok(!joined.includes(stepNote), 'the child received unclaimed parent input');
      }
      const first = active.childRequests.length === 0;
      active.childRequests.push({ model: body.model, bytes: wire.length,
        sessionId: request.headers['x-deepseek-harness-session-id'],
        afterToolModelReplyMs: performance.now() - active.toolModelReplyAt });
      if (active.cancelChild) {
        await once(reply, 'close');
        return;
      }
      if (first) {
        if (active.fastChild) await active.parentSecond.promise;
        else {
          await active.idle.promise;
          await setTimeout(80);
        }
      }
      if (active.readChild) {
        if (!active.stock) assert.ok(!body.tools.some(tool => ['subagent', 'subagent_fork'].includes(tool.name)));
        if (!first) {
          const read = parts(body).find(block => block.type === 'tool_result' && block.tool_use_id === childRead.id);
          assert.ok(read && read.is_error !== true);
          const text = typeof read.content === 'string' ? read.content : read.content.map(block => block.text).join('');
          assert.equal(text, toolText(childRead, childCwd));
          const write = parts(body).find(block => block.type === 'tool_result' && block.tool_use_id === childWrite.id);
          assert.ok(write?.is_error);
        }
        response = first ? messagesAnswer(body, [childRead, childWrite], childCwd, false, childTask)
          : replyWith(body, searchLine, childAnswer);
      } else {
        response = replyWith(body, childTask, childAnswer);
      }
    } else if (active.createChild) {
      const n = active.requests.length;
      if (n === 0) {
        const cwd = active.denyCwd ? '../outside' : active.readChild ? 'child-folder' : undefined;
        response = messagesAnswer(body, [{ ...call, args: { ...call.args, cwd } }], workspace, false, rootTask);
        active.toolModelReplyAt = performance.now();
      }
      else {
        const results = parts(body).filter(block => block.type === 'tool_result');
        const receipt = results.find(block => block.tool_use_id === call.id);
        assert.ok(receipt);
        if (active.denyCwd) {
          assert.equal(n, 1);
          assert.equal(receipt.is_error, true);
          assert.ok(JSON.stringify(receipt.content).includes('working directory'));
          response = replyWith(body, rootTask, rootDone);
        } else if (n === 1) {
          assert.ok(JSON.stringify(receipt.content).includes(call.text));
          assert.ok(!joined.includes(childAnswer));
          active.parentSecond.resolve();
          if (active.fastChild) await waitForChildLog(active);
          response = replyWith(body, rootTask, rootInterim);
        } else {
          assert.equal(n, 2);
          assert.ok(JSON.stringify(receipt.content).includes(call.text));
          response = replyWith(body, childAnswer, rootDone);
        }
      }
      active.requests.push({ model: body.model, bytes: wire.length });
    } else {
      const markers = [...labels.keys()];
      const latest = all.toReversed().map(text => markers.find(marker => text.includes(marker))).find(Boolean);
      assert.ok(latest, 'request is missing a queued input');
      const observed = markers.filter(marker => joined.includes(marker));
      const index = active.requests.length;
      active.requests.push({ input: latest, bytes: wire.length, context: observed,
        stepNoteBeforeChild: joined.includes(stepNote) && joined.indexOf(stepNote) < joined.indexOf(childAnswer) });
      if (index === 0 && active.hold) {
        await once(reply, 'close');
        return;
      }
      if (index === 0 && active.failFirst) {
        reply.writeHead(400, { 'Content-Type': 'application/json' }).end('{"error":{"type":"invalid_request_error","message":"fixture rejects first queued request"}}');
        return;
      }
      response = replyWith(body, latest, labels.get(latest));
    }
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    active.errors.push(error.message);
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(depot, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port, DSHR_BENCH_IPC: '1' });
const nativeEnv = Object.fromEntries(Object.entries(env).filter(([name]) => name.toLowerCase() !== 'path'));
nativeEnv.Path = '';

const list = data => withDshHistory(install, data, 'zstd', store => store.list());
const log = (data, id) => withDshHistory(install, data, 'zstd', async store => {
  const handle = await store.open(id, 'read');
  try { return await handle.read(); } finally { await handle.close(); }
});

async function waitForChildLog(active) {
  const deadline = performance.now() + 6000;
  while (performance.now() < deadline) {
    const entries = await list(active.data);
    const id = entries.find(entry => entry.header.origin === 'subagent')?.header.id;
    if (id) {
      const child = await log(active.data, id);
      if (child.events.some(event => event.type === 'turn/end' && event.data.reason.kind === 'completed')) {
        await setTimeout(500);
        return;
      }
    }
    await setTimeout(40);
  }
  assert.fail('the child did not finish while the parent was receiving its second response');
}

async function run(label, data, { stock = false, id, task = resumeTask, createChild = false,
  fastChild = false, failFirst = false, hold = false, readChild = false, denyCwd = false, cancelChild = false,
  standalone = false, previousTurns = 0, originalPersistence = false, rejectSubagent = false } = {}) {
  const patch = join(depot, label + '.patch.yml');
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-deepseek', config: { reasoningEffort: 'off', thinking: 'disabled' } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  ]));
  const profile = join(depot, label + '.profile.json');
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const tail = [...(id ? ['--session-id', id] : []), '--json', '--', task];
  const cmd = stock ? process.execPath : cli;
  const args = stock ? [originalCli, '--profile', 'headless', '--patch', patch, ...(readChild ? ['--permission-mode', 'read-only'] : []), ...tail]
    : ['headless', ...(standalone ? ['--data-dir', data, '--reasoning-effort', 'off'] : ['--profile', profile]), '--model', 'deepseek-flash',
      ...(createChild ? ['--allow-tool', call.name] : []),
      ...(originalPersistence ? ['--persistence', 'dsh'] : []),
      ...(readChild ? ['--allow-tool', 'read', '--allow-tool', 'write', '--permission-mode', 'read-only'] : []),
      ...(hold || cancelChild ? ['--cancel-after-ms', cancelChild ? '3000' : '1000'] : []), ...tail];
  const active = { data, stock, createChild, fastChild, hold, failFirst, readChild, denyCwd, cancelChild, previousTurns, idle: Promise.withResolvers(),
    parentSecond: Promise.withResolvers(), requests: [], childRequests: [], errors: [] };
  current = active;
  const start = performance.now();
  const proc = spawn(meter ?? cmd, meter ? [cmd, ...args] : args, { cwd: workspace, env: stock || originalPersistence ? env : nativeEnv, timeout: 40000 });
  const rows = [], parseErrors = [];
  const lines = createInterface({ input: proc.stdout, crlfDelay: Infinity });
  lines.on('line', line => {
    try {
      const row = JSON.parse(line);
      rows.push(row);
      if (row.type === 'status' && row.phase === 'turn_end' && row.turn === previousTurns + 1) active.idle.resolve();
    } catch { parseErrors.push(line); }
  });
  let stderr = '';
  proc.stderr.setEncoding('utf8').on('data', text => { stderr += text; });
  const [code] = await once(proc, 'close');
  const elapsedMs = performance.now() - start;
  active.idle.resolve();
  active.parentSecond.resolve();
  assert.deepEqual(parseErrors, [], label);
  assert.deepEqual(active.errors, [], label);
  if (rejectSubagent) {
    assert.equal(code, 1, label);
    assert.match(rows.at(-1).message, /is a subagent session and cannot be driven directly/);
    assert.equal(active.requests.length, 0);
    return;
  }
  assert.equal(code, failFirst || hold || cancelChild ? 1 : 0, label + '\n' + stderr + '\n' + JSON.stringify(rows.at(-1)));
  const final = rows.at(-1);
  assert.equal(final.type, 'final', label);
  assert.equal(final.reason.kind, failFirst ? 'error' : hold || cancelChild ? 'aborted' : 'completed', label);
  const sessionId = rows[0].sessionId;
  assert.ok(sessionId && (!id || id === sessionId));
  if (!stock && !originalPersistence) assert.ok(!stderr.includes('DSHR_NODE_IPC '), label);
  const resources = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (meter) assert.ok(resources, label);
  const peakCommitBytes = resources && JSON.parse(resources.slice('DSHR_PROCESS_TREE '.length)).peakCommitBytes;
  return { sessionId, rows, final, requests: active.requests, childRequests: active.childRequests, elapsedMs, peakCommitBytes };
}

async function forkReport() {
  const seed = join(depot, 'fork-seed');
  const initial = await run('seed-parent', seed, { task: afterDrain });
  const seedEvents = (await log(seed, initial.sessionId)).events;
  const cut = seedEvents.findLastIndex(event => event.type === 'turn/end') + 1;
  assert.ok(cut > 0);
  const pendingSeed = join(depot, 'fork-pending-seed');
  const pendingEvents = [...seedEvents.slice(0, cut - 1),
    { ...splice('next-step', 0, [userMessage('parent-pending-input', stepNote)]), seq: cut - 1, time: seedEvents[cut - 1].time },
    { ...seedEvents[cut - 1], seq: cut },
  ];
  await withDshHistory(install, pendingSeed, 'zstd', store => writeHistory(store, initial.sessionId, workspace, pendingEvents));

  async function fork(label, { stock = false, fresh = false, cancelChild = false,
    readChild = false, originalPersistence = false, pending = false } = {}) {
    const data = join(depot, label + '-sessions');
    if (!fresh) await cp(pending ? pendingSeed : seed, data, { recursive: true });
    const result = await run(label, data, { stock, createChild: true, task: rootTask, cancelChild,
      readChild, originalPersistence, ...(fresh ? {} : { id: initial.sessionId, previousTurns: 1 }) });
    const child = (await list(data)).find(row => row.header.parentSession === result.sessionId).header;
    assert.equal(child.origin, 'subagent');
    assert.equal(child.delegationDepth, 1);
    assert.equal(child.isSeeded, !fresh);
    const childEvents = (await log(data, child.id)).events;
    const prefix = pending ? pendingEvents : seedEvents.slice(0, cut);
    const local = fresh ? childEvents : childEvents.slice(prefix.length + 1);
    if (!fresh) {
      assert.deepEqual(childEvents.slice(0, prefix.length), prefix);
      assert.equal(childEvents[prefix.length].type, 'session/end-seed');
      assert.equal(childEvents[prefix.length].data.inherited, true);
    }
    if (pending) assert.ok(local.some(event => event.type === 'agent/inbox/spliced'
      && event.data.target === 'next-step' && event.data.outcome === 'canceled'));
    const descriptor = local.find(event => event.type === 'subagent/descriptor').data;
    assert.equal(descriptor.provider, 'fork');
    assert.equal(descriptor.mode, stock ? 'continuable' : 'one-shot');
    assert.ok(local.some(event => event.type === 'approval/policy'
      && event.data.policy === 'never' && event.data.source === 'delegation'));
    assert.equal(local.findLast(event => event.type === 'turn/end').data.reason.kind, cancelChild ? 'aborted' : 'completed');
    assert.ok(result.childRequests.every(request => request.model === result.requests[0].model));
    assert.equal(result.childRequests.length, readChild ? 2 : 1);
    const parent = (await log(data, result.sessionId)).events;
    const delivery = parent.filter(event => event.type === 'user/message' && event.data.source.kind === 'subagent-settled');
    assert.equal(delivery.length, cancelChild ? 0 : 1);
    if (!cancelChild) {
      assert.equal(result.final.text, rootDone);
      assert.equal(delivery[0].data.source.senderSessionId, child.id);
      assert.ok(JSON.stringify(delivery[0].data.content).includes(childAnswer));
    }
    if (readChild) {
      assert.ok(local.some(event => event.type === 'sandbox/mode' && event.data.mode === 'read-only'));
      await assert.rejects(readFile(join(childCwd, 'child-write.txt')), { code: 'ENOENT' });
    }
    return { data, childId: child.id, events: childEvents.length, inherited: fresh ? 0 : prefix.length,
      elapsedMs: result.elapsedMs, firstChildRequestMs: result.childRequests[0].afterToolModelReplyMs,
      peakCommitBytes: result.peakCommitBytes };
  }

  const native = await fork('native-fork');
  const stock = await fork('stock-fork', { stock: true });
  const unseeded = await fork('native-fresh-fork', { fresh: true });
  const readOnly = await fork('native-read-only-fork', { readChild: true });
  const originalStore = await fork('native-fork-original-store', { originalPersistence: true });
  const cancelled = await fork('native-fork-cancelled', { cancelChild: true });
  const pending = await fork('native-fork-pending', { pending: true });
  await run('stock-rejects-driving-child', native.data, { stock: true, id: native.childId,
    task: resumeAfterFailure, rejectSubagent: true });
  const adopted = await run('stock-adopts-fork-parent', native.data, { stock: true, id: initial.sessionId, task: resumeAfterFailure });
  assert.deepEqual(adopted.requests.map(request => request.input), [resumeAfterFailure]);

  const samples = [];
  for (let index = -2; trials && index < trials; index++) {
    const row = {};
    for (const backend of index % 2 === 0 ? ['stock', 'rust'] : ['rust', 'stock']) {
      await setTimeout(125);
      const { elapsedMs, firstChildRequestMs, peakCommitBytes } = await fork(`fork-bench-${index}-${backend}`, { stock: backend === 'stock' });
      row[backend] = { elapsedMs, firstChildRequestMs, peakCommitBytes };
    }
    if (index >= 0) samples.push(row);
  }
  const summary = backend => {
    const quantile = (field, p) => samples.map(row => row[backend][field]).toSorted((a, b) => a - b)[Math.ceil(samples.length * p) - 1];
    return { p50Ms: quantile('elapsedMs', .5), p95Ms: quantile('elapsedMs', .95),
      startP50Ms: quantile('firstChildRequestMs', .5), startP95Ms: quantile('firstChildRequestMs', .95),
      ...(meter && { peakCommitBytesP50: quantile('peakCommitBytes', .5) }) };
  };
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model, cliSha256: digest(await readFile(cli)),
    native, stock, unseeded, readOnly, originalStore, cancelled, pending,
    stockReadsRustChild: true, stockRejectsDrivingChildDirectly: true, stockAdoptsRustParent: true,
    ...(trials && { performance: { trials, stock: summary('stock'), rust: summary('rust'), samples } }) }, null, 2) + '\n');
}

function splice(target, start, inserted) { return { type: 'agent/inbox/spliced', data: { target, start, inserted } }; }
function userMessage(id, text) { return { id, role: 'user', source: { kind: 'user' }, content: [{ type: 'text', text }] }; }
function checkParent(added, requests, sequence, initialTurn) {
  assert.deepEqual(requests.map(event => event.input), sequence);
  const values = added.filter(event => event.type === 'user/message').map(event => event.data);
  for (const marker of sequence) assert.equal(values.filter(message => JSON.stringify(message.content).includes(marker)).length, 1);
  const claims = added.filter(event => event.type === 'agent/inbox/spliced' && event.data.target === 'next-turn'
    && event.data.removedCount && event.data.outcome === undefined);
  for (const event of claims) assert.equal(event.data.removedCount, 1);
  const opened = added.filter(event => event.type === 'turn/start').map(event => event.data.turn);
  assert.deepEqual(opened, sequence.map((_, index) => initialTurn + index));
}

async function checkFresh(data, run, { stock = false, busy = false, read = false } = {}) {
  assert.equal(run.final.text, rootDone);
  assert.equal(run.requests.length, 3);
  assert.equal(run.childRequests.length, read ? 2 : 1);
  assert.ok(run.childRequests.every(request => request.model === run.requests[0].model));
  const headers = (await list(data)).map(row => row.header);
  assert.equal(headers.length, 2);
  const child = headers.find(row => row.parentSession === run.sessionId);
  assert.equal(child.origin, 'subagent');
  assert.equal(child.isSeeded, false);
  assert.equal(child.delegationDepth, 1);
  const history = (await log(data, child.id)).events;
  const descriptor = history.find(event => event.type === 'subagent/descriptor');
  assert.equal(descriptor.data.version, 3);
  assert.equal(descriptor.data.provider, 'spawn');
  assert.equal(descriptor.data.mode, stock ? 'continuable' : 'one-shot');
  assert.equal(descriptor.data.label, call.args.description);
  assert.ok(history.some(event => event.type === 'approval/policy'
    && event.data.policy === 'never' && event.data.source === 'delegation'));
  assert.equal(history.findLast(event => event.type === 'turn/end').data.reason.kind, 'completed');
  if (read) {
    assert.ok(history.some(event => event.type === 'sandbox/mode'
      && event.data.mode === 'read-only' && event.data.source === 'delegation'));
    assert.ok(history.some(event => event.type === 'tool/result' && JSON.stringify(event.data).includes(searchLine)));
    await assert.rejects(readFile(join(childCwd, 'child-write.txt')), { code: 'ENOENT' });
  }
  const events = (await log(data, run.sessionId)).events;
  assert.ok(events.some(event => event.type === 'tool/result' && event.data.meta?.kind === 'activation'
    && event.data.meta.name === call.args.name));
  const delivery = events.filter(event => event.type === 'user/message' && event.data.source.kind === 'subagent-settled');
  assert.equal(delivery.length, 1);
  const notice = delivery[0].data;
  assert.ok(JSON.stringify(notice.content).includes(childAnswer));
  assert.equal(notice.source.senderSessionId, child.id);
  assert.equal(notice.source.stopReason, 'completed');
  const queued = events.find(event => event.type === 'agent/inbox/spliced'
    && event.data.inserted.some(message => message.id === notice.id));
  assert.equal(queued.data.target, busy ? 'next-step' : 'next-turn');
  assert.ok(queued.seq < delivery[0].seq);
  assert.deepEqual(boundaryEvents(run.rows).map(row => [row.phase, row.turn]), busy
    ? [['turn_start', 1], ['turn_end', 1]]
    : [['turn_start', 1], ['turn_end', 1], ['turn_start', 2], ['turn_end', 2]]);
  return { childId: child.id, notification: notice.source, queue: queued.data.target,
    modelRequests: { parent: run.requests.length, child: run.childRequests.length },
    elapsedMs: run.elapsedMs, peakCommitBytes: run.peakCommitBytes,
    firstChildRequestMs: run.childRequests[0].afterToolModelReplyMs };
}

async function spawnReport() {
  async function fresh(label, options = {}) {
    const data = join(depot, label + '-sessions');
    const result = await run(label, data, { ...options, fastChild: options.busy, createChild: true, task: rootTask });
    return { data, result, verified: await checkFresh(data, result, options) };
  }
  const slow = await fresh('native-idle');
  const busy = await fresh('native-busy', { busy: true });
  const read = await fresh('native-read-only', { standalone: true, readChild: true, read: true });
  const resume = await run('stock-adopts-native', slow.data, { stock: true, id: slow.result.sessionId, task: afterDrain });
  assert.deepEqual(resume.requests.map(request => request.input), [afterDrain]);
  assert.equal((await log(slow.data, slow.result.sessionId)).events.filter(event => event.type === 'user/message'
    && event.data.source.kind === 'subagent-settled').length, 1);
  const deniedData = join(depot, 'native-denied-cwd');
  const denied = await run('native-denied-cwd', deniedData, { createChild: true, denyCwd: true, task: rootTask });
  assert.equal(denied.childRequests.length, 0);
  assert.equal((await list(deniedData)).length, 1);
  const canceledData = join(depot, 'native-cancel-child');
  const canceled = await run('native-cancel-child', canceledData, { createChild: true, cancelChild: true, task: rootTask });
  assert.equal(canceled.childRequests.length, 1);
  const canceledChild = (await list(canceledData)).find(row => row.header.parentSession === canceled.sessionId);
  assert.equal((await log(canceledData, canceledChild.header.id)).events.findLast(event => event.type === 'turn/end').data.reason.kind, 'aborted');
  assert.equal((await log(canceledData, canceled.sessionId)).events.filter(event => event.type === 'user/message'
    && event.data.source.kind === 'subagent-settled').length, 0);
  const samples = [];
  for (let i = -2; trials && i < trials; i++) {
    const row = {};
    for (const label of i % 2 === 0 ? ['stock', 'rust'] : ['rust', 'stock']) {
      await setTimeout(125);
      const { verified } = await fresh('start-' + i + '-' + label, { stock: label === 'stock' });
      row[label] = { elapsedMs: verified.elapsedMs, firstChildRequestMs: verified.firstChildRequestMs,
        peakCommitBytes: verified.peakCommitBytes };
    }
    if (i >= 0) samples.push(row);
  }
  const summarize = label => {
    const quantile = (field, p) => samples.map(row => row[label][field]).toSorted((a, b) => a - b)[Math.ceil(samples.length * p) - 1];
    return { p50Ms: quantile('elapsedMs', .5), p95Ms: quantile('elapsedMs', .95),
      childStartP50Ms: quantile('firstChildRequestMs', .5), childStartP95Ms: quantile('firstChildRequestMs', .95),
      ...(meter && { peakCommitBytesP50: quantile('peakCommitBytes', .5) }) };
  };
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model, cliSha256: digest(await readFile(cli)),
    oneShot: { idle: slow.verified, busy: busy.verified, readOnly: read.verified, nodeOffPath: true,
      standaloneChildTools: true, readOnlyChildWriteRejected: true,
      parentResumedByStock: true, deniedOutsideWorkspace: true, parentCancelTerminatesChild: true },
    ...(trials && { performance: { trials, stock: summarize('stock'), rust: summarize('rust'), samples } }) }, null, 2) + '\n');
}

async function resumeReport() {
  const stockData = join(depot, 'stock-tree');
  const tree = await run('stock-tree', stockData, { stock: true, createChild: true, task: rootTask });
  assert.equal(tree.final.text, rootDone);
  assert.equal(tree.requests.length, 3);
  assert.equal(tree.childRequests.length, 1);
  assert.equal(tree.childRequests[0].model, tree.requests[0].model);
  const parent = await log(stockData, tree.sessionId);
  const child = (await list(stockData)).map(item => item.header).find(header => header.parentSession === tree.sessionId);
  assert.equal(child.origin, 'subagent');
  assert.equal(child.delegationDepth, 1);
  assert.equal(child.isSeeded, false);
  assert.equal(tree.childRequests[0].sessionId, child.id);
  const childEvents = (await log(stockData, child.id)).events;
  const descriptor = childEvents.find(event => event.type === 'subagent/descriptor');
  assert.equal(descriptor.data.provider, 'spawn');
  assert.ok(tree.childRequests[0].afterToolModelReplyMs > 0);
  assert.equal(childEvents.findLast(event => event.type === 'turn/end').data.reason.kind, 'completed');
  const settlement = parent.events.find(event => event.type === 'agent/inbox/spliced' && event.data.target === 'next-turn'
    && event.data.inserted.some(message => message.source.kind === 'subagent-settled'));
  assert.ok(settlement);
  const notice = settlement.data.inserted[0];
  assert.equal(notice.source.senderSessionId, child.id);
  assert.equal(notice.source.stopReason, 'completed');
  assert.ok(JSON.stringify(notice.content).includes(childAnswer));
  assert.ok(parent.events.find(event => event.type === 'turn/end' && event.data.turn === 1).seq < settlement.seq);
  const childDelivery = parent.events.find(event => event.type === 'user/message' && event.data.id === notice.id);
  assert.ok(parent.events.find(event => event.type === 'turn/start' && event.data.turn === 2).seq < childDelivery.seq);
  assert.deepEqual(boundaryEvents(tree.rows).map(row => [row.phase, row.turn]),
    [['turn_start', 1], ['turn_end', 1], ['turn_start', 2], ['turn_end', 2]]);

  const busyData = join(depot, 'stock-busy-tree');
  const busy = await run('stock-busy-tree', busyData, { stock: true, createChild: true, fastChild: true, task: rootTask });
  assert.equal(busy.final.text, rootDone);
  assert.equal(busy.childRequests.length, 1);
  assert.deepEqual(boundaryEvents(busy.rows).map(row => [row.phase, row.turn]), [['turn_start', 1], ['turn_end', 1]]);
  const busyParent = await log(busyData, busy.sessionId);
  const steered = busyParent.events.find(event => event.type === 'agent/inbox/spliced'
    && event.data.inserted.some(message => message.source.kind === 'subagent-settled'));
  assert.equal(steered.data.target, 'next-step');

  const seed = join(depot, 'pending');
  const events = parent.events.slice(0, settlement.seq + 1);
  const append = event => events.push({ ...event, seq: events.length, time: events.at(-1).time + 1 });
  append(splice('next-step', 0, [userMessage('step-note-fixture', stepNote)]));
  append(splice('next-turn', 1, [userMessage('durable-backlog-fixture', backlog)]));
  await withDshHistory(install, seed, 'zstd', store => writeHistory(store, tree.sessionId, workspace, events));
  const sequence = [childAnswer, backlog, resumeTask];
  const inspect = async data => {
    const snapshot = await log(data, tree.sessionId);
    assert.deepEqual(snapshot.events.slice(0, events.length), events);
    return snapshot.events.slice(events.length);
  };

  async function drain(label, stock) {
    const data = join(depot, label + '-sessions');
    await cp(seed, data, { recursive: true });
    const resumed = await run(label, data, { stock, id: tree.sessionId });
    const added = await inspect(data);
    checkParent(added, resumed.requests, sequence, 2);
    assert.equal(resumed.final.text, labels.get(resumeTask));
    assert.ok(resumed.requests[0].stepNoteBeforeChild);
    assert.deepEqual(resumed.requests[0].context, [childAnswer]);
    assert.deepEqual(resumed.requests[1].context, [childAnswer, backlog]);
    assert.deepEqual(resumed.requests[2].context, sequence);
    assert.equal(added.filter(event => event.type === 'agent/inbox/spliced' && event.data.target === 'next-turn'
      && event.data.removedCount === 1).length, 3);
    const delivered = added.find(event => event.type === 'user/message' && event.data.id === notice.id);
    assert.deepEqual(delivered.data, notice);
    return { data, elapsedMs: resumed.elapsedMs, peakCommitBytes: resumed.peakCommitBytes, requests: resumed.requests };
  }
  const original = await drain('original-resumes', true);
  const native = await drain('rust-resumes', false);
  const stockAdopts = await run('stock-adopts-drained', native.data, { stock: true, id: tree.sessionId, task: afterDrain });
  assert.deepEqual(stockAdopts.requests.map(request => request.input), [afterDrain]);
  const adopted = await inspect(native.data);
  assert.equal(adopted.filter(event => event.type === 'user/message' && event.data.id === notice.id).length, 1);

  const failedData = join(depot, 'failed');
  await cp(seed, failedData, { recursive: true });
  const rejected = await run('rejected-queued-input', failedData, { id: tree.sessionId, failFirst: true });
  assert.deepEqual(rejected.requests.map(request => request.input), [childAnswer]);
  const recovered = await run('recover-unclaimed-input', failedData, { id: tree.sessionId, task: resumeAfterFailure });
  assert.deepEqual(recovered.requests.map(request => request.input), [backlog, resumeTask, resumeAfterFailure]);
  const recovery = await inspect(failedData);
  assert.equal(recovery.filter(event => event.type === 'user/message' && event.data.id === notice.id).length, 1);

  const cancelledData = join(depot, 'cancelled');
  await cp(seed, cancelledData, { recursive: true });
  const cancelled = await run('cancelled-queued-input', cancelledData, { id: tree.sessionId, hold: true });
  assert.deepEqual(cancelled.requests.map(request => request.input), [childAnswer]);
  const afterCancel = await inspect(cancelledData);
  assert.ok(afterCancel.some(event => event.type === 'agent/inbox/spliced' && event.data.target === 'next-turn'
    && event.data.outcome === 'canceled' && event.data.removedCount === 2));
  const fresh = await run('fresh-after-cancel', cancelledData, { id: tree.sessionId, task: afterDrain });
  assert.deepEqual(fresh.requests.map(request => request.input), [afterDrain]);
  assert.deepEqual(fresh.requests[0].context, [childAnswer, afterDrain]);

  const samples = [];
  for (let i = -2; trials && i < trials; i++) {
    const row = {};
    for (const label of i % 2 === 0 ? ['stock', 'rust'] : ['rust', 'stock']) {
      await setTimeout(125);
      row[label] = await drain('bench-' + i + '-' + label, label === 'stock');
    }
    if (i >= 0) samples.push(row);
  }
  const summarizeRuns = label => {
    const its = samples.map(sample => sample[label]);
    const quantile = (values, p) => values.toSorted((a, b) => a - b)[Math.ceil(values.length * p) - 1];
    const timings = its.map(row => row.elapsedMs);
    return { p50Ms: quantile(timings, .50), p95Ms: quantile(timings, .95),
      ...(meter && { peakCommitBytesP50: quantile(its.map(row => row.peakCommitBytes), .50) }) };
  };
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model, cliSha256: digest(await readFile(cli)),
    stockSubagent: { separateUnseededChild: true, sameModelWithoutParentPrompt: true, startReceipt: call.text,
      parentWaitsAfterFirstTurn: true, noticeSource: notice.source, counts: { parent: 3, child: 1 },
      parentLogEvents: parent.events.length, childLogEvents: childEvents.length,
      firstChildRequestAfterParentToolResponseMs: tree.childRequests[0].afterToolModelReplyMs,
      activeParent: { requests: busy.requests.length, nextStepNotice: true, sameTurn: true,
        firstChildRequestAfterParentToolResponseMs: busy.childRequests[0].afterToolModelReplyMs } },
    resumed: { original, native, sameInputOrder: true, nextStepBeforeOriginalNotice: true, stockAdoptsRust: true,
      failurePreservedUnclaimed: true, cancellationDiscardedUnclaimed: true, originalNoticePreserved: true },
    ...(trials && { performance: { trials, stock: summarizeRuns('stock'), rust: summarizeRuns('rust'), samples } }) }, null, 2) + '\n');
}

try {
  if (mode === 'spawn') await spawnReport();
  else if (mode === 'fork') await forkReport();
  else await resumeReport();
} finally {
  server.closeAllConnections();
  server.close();
}
