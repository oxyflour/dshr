import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const trials = Number(process.argv[5] ?? 0);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const meter = process.env.DSHR_PROCESS_TREE_EXE;
const originalStore = process.env.DSHR_TEST_ORIGINAL_PERSISTENCE === '1';
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const pkg of ['dsh', 'dsh-subagent', 'dsh-tool-subagent-control']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const root = await mkdtemp(join(tmpdir(), 'dshr-subagent-relay-'));
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const loopbackGuard = new URL('./loopback-only.mjs', import.meta.url).href;
const workspace = join(root, 'workspace'), home = join(root, 'home'), data = join(root, 'sessions');
await mkdir(workspace);
const task = 'Act as the parent in the isolated relay fixture.';
const delegated = 'Act as the reviewer in the isolated relay fixture.';
const reply = 'The isolated reviewer has handled the request.';
const liveMessage = 'Follow-up while the reviewer is still running.';
const restartMessage = 'Follow-up after the parent and reviewer restarted.';
const afterStop = 'Follow-up after the interrupted turn.';
const officialFollowup = 'Follow-up from the unmodified official runner.';
const forkSeedText = 'Settled history visible to a forked reviewer.';
const parked = 'Previously parked fixture input that will be interrupted.';
const queued = 'Unclaimed message that must survive an interruption.';
const tools = ['interrupt_agent', 'list_agents', 'send_message'];
const spawnChild = { name: 'subagent', id: 'relay_spawn', args: {
  name: 'reviewer', description: 'A resumable fixture reviewer', prompt: delegated,
} };
const forkChild = { ...spawnChild, name: 'subagent_fork', id: 'relay_fork' };
const list = { name: 'list_agents', id: 'relay_list', args: {} };
const send = (id, message, agent = 'reviewer') => ({ name: 'send_message', id, args: { agent, message } });
const interrupt = { name: 'interrupt_agent', id: 'relay_stop', args: { agent: 'reviewer' } };
const readRows = stdout => stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
const textOf = payload => typeof payload === 'string' ? payload : payload.map(block => block.text).join('');

let active;
const server = createServer(async (request, response) => {
  const caseRun = active;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const bytes = [];
    for await (const chunk of request) bytes.push(chunk);
    const input = JSON.parse(Buffer.concat(bytes));
    const blocks = input.messages.flatMap(message => message.content);
    const visible = blocks.filter(block => block.type === 'text').map(block => block.text).join('\n');
    if (!visible.includes(caseRun.parentPrompt)) {
      assert.ok(visible.includes(delegated) || visible.includes(afterStop));
      caseRun.childRequests.push(visible);
      assert.ok((input.tools ?? []).every(tool => !['subagent', 'subagent_fork', ...tools, 'working_directory'].includes(tool.name)));
      caseRun.childStarted.resolve();
      if (['interrupt', 'parked-stop'].includes(caseRun.mode)) {
        if (caseRun.mode === 'parked-stop') assert.ok(visible.includes(parked) && !visible.includes(queued));
        await once(response, 'close');
        caseRun.childCancelled = true;
        return;
      }
      if (['live', 'fork'].includes(caseRun.mode) && caseRun.childRequests.length === 1) await caseRun.releaseChild.promise;
      const expected = caseRun.mode === 'restart' ? restartMessage : caseRun.mode === 'after-stop' ? afterStop
        : caseRun.mode === 'stock-resume' ? officialFollowup
        : caseRun.mode === 'drain' ? [queued, afterStop][caseRun.childRequests.length - 1] : delegated;
      const text = messagesAnswer(input, 'text', undefined, false, expected)
        .replace(JSON.stringify(chunks[0]), JSON.stringify(reply)).replace(JSON.stringify(chunks[1]), '""');
      response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(text);
      return;
    }
    const index = caseRun.parentRequests++;
    const defs = input.tools.filter(tool => tools.includes(tool.name)).map(tool => tool.name).sort();
    assert.deepEqual(defs, tools);
    const results = blocks.filter(block => block.type === 'tool_result');
    for (const call of caseRun.calls.slice(0, index)) {
      const result = results.find(row => row.tool_use_id === call.id);
      assert.ok(result, call.id);
      caseRun.results.set(call.id, { isError: result.is_error === true, text: textOf(result.content) });
    }
    const next = caseRun.calls[index];
    if (['interrupt', 'parked-stop'].includes(caseRun.mode) && next?.name === 'interrupt_agent') await caseRun.childStarted.promise;
    const trimmed = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(messagesAnswer(trimmed, next ? [next] : 'text', undefined, false, caseRun.parentPrompt));
    if (['live', 'fork'].includes(caseRun.mode) && next?.name === 'send_message') {
      await delay(350);
      caseRun.releaseChild.resolve();
    }
  } catch (error) {
    caseRun.error = error;
    caseRun.releaseChild.resolve();
    caseRun.childStarted.resolve();
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;
const patch = join(root, 'patch.yml'), profile = join(root, 'profile.json');
async function configuration(patch, profile, data) {
  await writeFile(patch, JSON.stringify([
  { id: 'tool-subagent-control', config: { interrupt: true } },
  { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  { id: 'llm-deepseek', config: { baseURL: `http://127.0.0.1:${port}`, reasoningEffort: 'off' } },
  { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true }, { id: 'llm-retry', disabled: true },
  { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
}
await configuration(patch, profile, data);
const inheritedEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
const env = { ...inheritedEnv, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'),
  DSH_TELEMETRY_DISABLED: '1', DEEPSEEK_API_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(port) };

async function run(mode, calls, { resume, extra = [], official = false, config, measured = false, parentPrompt = task } = {}) {
  active = { mode, calls, parentRequests: 0, childRequests: [], childCancelled: false, results: new Map(),
    releaseChild: Promise.withResolvers(), childStarted: Promise.withResolvers(), parentPrompt };
  const delegation = calls.find(call => call === spawnChild || call === forkChild)?.name;
  const entry = official ? ['--import', loopbackGuard, stock, '--profile', 'headless', '--patch', config?.patch ?? patch]
    : ['headless', '--profile', config?.profile ?? profile, ...(originalStore ? ['--persistence', 'dsh'] : []),
      ...[...tools, ...extra, ...(delegation ? [delegation] : [])].flatMap(tool => ['--allow-tool', tool])];
  const args = [...entry, '--permission-mode', 'read-only',
    ...(resume ? ['--session-id', resume] : []), '--json', '--', parentPrompt];
  const engine = official ? process.execPath : cli;
  const measure = measured && meter;
  try {
    const start = performance.now();
    const { stdout, stderr } = await exec(measure || engine, measure ? [engine, ...args] : args,
      { cwd: workspace, env, timeout: 35_000, maxBuffer: 4 * 1024 * 1024 });
    const elapsedMs = performance.now() - start;
    assert.ok(!active.error, active.error?.stack);
    const rows = readRows(stdout);
    assert.equal(rows.at(-1).reason.kind, 'completed');
    const resources = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
    if (measure) assert.ok(resources, stderr);
    const peakCommitBytes = resources && JSON.parse(resources.slice('DSHR_PROCESS_TREE '.length)).peakCommitBytes;
    return { ...active, id: rows[0].sessionId, elapsedMs, ...(peakCommitBytes && { peakCommitBytes }) };
  } catch (error) {
    throw active.error ?? error;
  } finally {
    active.releaseChild.resolve();
    active.childStarted.resolve();
  }
}

function log(id, directory = data) {
  return withDshHistory(install, directory, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return { header: handle.header, events: (await handle.read()).events }; }
    finally { await handle.close(); }
  });
}

async function measureResume(seed, parent, child) {
  const samples = [];
  const call = send('relay_benchmark', restartMessage);
  for (let index = -2; index < trials; index++) {
    const sample = {};
    const order = index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official'];
    for (const engine of order) {
      const stem = join(root, `bench-${engine}-${index}`);
      const directory = stem + '-sessions';
      const config = { patch: stem + '.yml', profile: stem + '.json' };
      await cp(seed, directory, { recursive: true });
      await configuration(config.patch, config.profile, directory);
      await delay(125);
      const result = await run('restart', [call], { resume: parent, extra: ['read'],
        official: engine === 'official', config, measured: true });
      assert.deepEqual(result.results.get(call.id), { isError: false, text: 'message delivered to agent reviewer' });
      assert.equal(result.childRequests.length, 1);
      relayIn((await log(child, directory)).events, parent, restartMessage, 'next-step');
      sample[engine] = { elapsedMs: result.elapsedMs, ...(result.peakCommitBytes && { peakCommitBytes: result.peakCommitBytes }) };
    }
    if (index >= 0) samples.push(sample);
  }
  const summaries = Object.fromEntries(['official', 'rust'].map(engine => [engine,
    Object.fromEntries(Object.keys(samples[0][engine]).map(metric => {
      const sorted = samples.map(sample => sample[engine][metric]).toSorted((a, b) => a - b);
      return [metric, { p50: sorted[Math.ceil(.5 * trials) - 1], p95: sorted[Math.ceil(.95 * trials) - 1] }];
    }))]));
  return { trials, warmups: 2, sameSeedAndOutcome: true, summaries, samples };
}

function childId(parent) {
  const facts = parent.events.filter(event => event.type === 'subagent/catalog');
  assert.equal(facts.length, 1);
  assert.equal(facts[0].data.mode, 'continuable');
  assert.equal(facts[0].data.name, 'reviewer');
  return facts[0].data.childId;
}

function relayIn(events, parent, text, target) {
  const splice = events.find(event => event.type === 'agent/inbox/spliced' && event.data.inserted.some(message =>
    message.content?.some(block => block.text === text)));
  assert.ok(splice, text);
  assert.equal(splice.data.target, target);
  const message = splice.data.inserted.find(message => message.content.some(block => block.text === text));
  assert.deepEqual(message.source, { kind: 'agent-message', form: 'relay', senderSessionId: parent });
  const delivered = events.filter(event => event.type === 'user/message' && event.data.id === message.id);
  assert.equal(delivered.length, 1);
  assert.ok(delivered[0].seq > splice.seq);
}

try {
  const liveCall = send('relay_live', liveMessage);
  const live = await run('live', [spawnChild, list, liveCall], { extra: ['read'] });
  assert.deepEqual(live.results.get(liveCall.id), { isError: false, text: 'message delivered to agent reviewer' });
  assert.match(live.results.get(list.id).text, /reviewer \[running\]/);
  assert.equal(live.childRequests.length, 2);
  assert.ok(live.childRequests[1].includes(liveMessage));
  const first = await log(live.id), id = childId(first);
  const before = await log(id);
  assert.equal(before.header.parentSession, live.id);
  const descriptor = before.events.find(event => event.type === 'subagent/descriptor').data;
  assert.deepEqual(descriptor.toolFilter, { allow: ['read'] });
  assert.equal(descriptor.agentProvider, 'deepseek-official');
  relayIn(before.events, live.id, liveMessage, 'next-step');
  const seed = join(root, 'benchmark-seed');
  if (trials) await cp(data, seed, { recursive: true });

  const resumedCall = send('relay_cold', restartMessage);
  const resumed = await run('restart', [resumedCall], { resume: live.id, extra: ['read', 'working_directory'] });
  assert.equal(resumed.results.get(resumedCall.id).isError, false);
  assert.equal(resumed.childRequests.length, 1);
  assert.ok(resumed.childRequests[0].includes(liveMessage) && resumed.childRequests[0].includes(restartMessage));
  const after = await log(id);
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
  relayIn(after.events, live.id, restartMessage, 'next-step');

  const foreign = send('relay_foreign', 'Must never appear in a foreign child.', id);
  const rejected = await run('foreign', [foreign]);
  assert.equal(rejected.results.get(foreign.id).isError, true);
  assert.equal(rejected.childRequests.length, 0);
  assert.deepEqual((await log(id)).events, after.events);

  const fromStock = send('relay_official', officialFollowup);
  const official = await run('stock-resume', [fromStock], { resume: live.id, official: true });
  assert.equal(official.results.get(fromStock.id).isError, false);
  assert.equal(official.childRequests.length, 1);
  const stockHistory = await log(id);
  assert.deepEqual(stockHistory.events.slice(0, after.events.length), after.events);
  relayIn(stockHistory.events, live.id, officialFollowup, 'next-step');

  await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'write');
    try {
      await handle.append([{ type: 'agent/inbox/spliced', seq: stockHistory.events.length, time: Date.now(), data: {
        target: 'next-turn', start: 0, inserted: [{ id: 'fixture-parked-input', role: 'user',
          source: { kind: 'agent-message', form: 'relay', senderSessionId: live.id },
          content: [{ type: 'text', text: parked }] }],
      } }]);
    } finally { await handle.close(); }
  });
  const queuedCall = send('relay_with_parked', queued);
  const parkStop = { ...interrupt, id: 'relay_stop_with_parked' };
  const parkedStop = await run('parked-stop', [queuedCall, parkStop], { resume: live.id, extra: ['read'] });
  assert.equal(parkedStop.results.get(queuedCall.id).isError, false);
  assert.equal(parkedStop.results.get(parkStop.id).isError, false);
  const parkedHistory = await log(id);
  assert.equal(parkedHistory.events.findLast(event => event.type === 'turn/end').data.reason.reason.kind, 'parent');
  assert.ok(!parkedHistory.events.some(event => event.type === 'user/message'
    && event.data.content.some(block => block.text === queued)));
  const drain = send('relay_drain', afterStop);
  const drained = await run('drain', [drain], { resume: live.id, extra: ['read'] });
  assert.equal(drained.results.get(drain.id).isError, false);
  assert.equal(drained.childRequests.length, 2);
  assert.ok(drained.childRequests[0].includes(queued) && !drained.childRequests[0].includes(afterStop));
  const drainedHistory = await log(id);
  assert.deepEqual(drainedHistory.events.slice(0, parkedHistory.events.length), parkedHistory.events);
  relayIn(drainedHistory.events, live.id, queued, 'next-turn');
  relayIn(drainedHistory.events, live.id, afterStop, 'next-turn');

  const stopped = await run('interrupt', [spawnChild, interrupt]);
  assert.equal(stopped.results.get(interrupt.id).text, 'interrupt requested for agent reviewer');
  assert.equal(stopped.childCancelled, true);
  const stoppedChild = childId(await log(stopped.id));
  const cancelledLog = await log(stoppedChild);
  const reason = cancelledLog.events.findLast(event => event.type === 'turn/end').data.reason;
  assert.deepEqual(reason, { kind: 'aborted', reason: { kind: 'parent' } });
  const restart = send('relay_after_stop', afterStop);
  const continued = await run('after-stop', [restart], { resume: stopped.id });
  assert.equal(continued.results.get(restart.id).isError, false);
  const continuation = await log(stoppedChild);
  assert.deepEqual(continuation.events.slice(0, cancelledLog.events.length), cancelledLog.events);
  relayIn(continuation.events, stopped.id, afterStop, 'next-step');

  const seedParent = await run('fork-seed', [], { parentPrompt: forkSeedText });
  const seedHistory = await log(seedParent.id);
  const forkMessage = send('relay_to_fork', liveMessage);
  const fork = await run('fork', [forkChild, forkMessage], { resume: seedParent.id });
  assert.equal(fork.results.get(forkMessage.id).isError, false);
  assert.equal(fork.childRequests.length, 2);
  assert.ok(fork.childRequests.every(request => request.includes(forkSeedText)));
  const forkHistory = await log(childId(await log(fork.id)));
  assert.equal(forkHistory.header.isSeeded, true);
  assert.deepEqual(forkHistory.events.slice(0, seedHistory.events.length), seedHistory.events);
  assert.equal(forkHistory.events[seedHistory.events.length].data.inherited, true);
  assert.equal(forkHistory.events.findLast(event => event.type === 'subagent/descriptor').data.provider, 'fork');
  relayIn(forkHistory.events, fork.id, liveMessage, 'next-step');

  const benchmark = trials ? await measureResume(seed, live.id, id) : undefined;

  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    persistence: originalStore ? 'dsh' : 'rust',
    liveNextStepReceipt: true, runningListMatchesRustChild: true, originalFormatCatalogAndReadback: true,
    coldRelayStartsNewTurnAndPreservesPrefix: true, noToolGrantGrowthOnResume: true, unrelatedTreeRejected: true,
    officialRunnerResumesRustChild: true, acceptedUnclaimedRelaySurvivedInterruptInOrder: true,
    targetedCancellationAndSameChildRestart: true,
    continuableForkPreservesInheritedHistory: true,
    ...(benchmark && { benchmark }),
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
  assert.equal(dirname(root), resolve(tmpdir()));
  assert.ok(basename(root).startsWith('dshr-subagent-relay-'));
  await rm(root, { recursive: true, force: true });
}
