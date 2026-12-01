import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH installation and release dshr executable');
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-session/package.json').version, version);
const { deriveEventMessage, foldSurface } = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-session')));
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(base, { recursive: true });
const root = await mkdtemp(join(base, 'dshr-session-surface-'));
const workspace = join(root, 'workspace');
await mkdir(workspace);
const headless = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const session = 'surface-fixture';

const text = text => ({ type: 'text', text });
const initial = 'Fixture prior head before re-baselining.';
const dormant = 'Fixture old system update.';
const retained = 'Fixture retained head after re-baselining.';
const compacted = 'Fixture compacted first exchange.';
function history(latest) {
  const events = [];
  const add = event => events.push({ ...event, seq: events.length, time: historyTime + events.length }) - 1;
  const replace = (start, end = start) => ({
    surfaceOp: { op: 'replace', startSeq: start, endSeq: end },
    sourceEventSeqs: Array.from({ length: end - start + 1 }, (_, offset) => start + offset),
  });
  const system = (turn, id, body, op = { surfaceOp: 'append' }) =>
    add({ type: 'system/message', data: { turn, step: 1,
      message: { id, role: 'system', source: { kind: 'system-prompt' }, content: body ? [text(body)] : [] },
    }, ...op });
  let head, firstTail;
  for (const event of completedTextHistory(4)) {
    if (event.type === 'step/start') {
      add(event);
      const { turn } = event.data;
      if (turn === 1) head = system(turn, 'initial', initial);
      if (turn === 2) firstTail = system(turn, 'first-tail', dormant);
      if (turn === 3) {
        system(turn, 'cleared', '', replace(firstTail));
        system(turn, 'retained-head', retained, replace(head));
      }
      if (turn === 4) system(turn, 'active-tail', latest);
    } else {
      add(event);
    }
  }
  const start = events.findIndex(event => event.type === 'user/message');
  const end = start + 1;
  const compaction = { compactionId: 'surface-fixture-compaction' };
  const started = add({ type: 'compaction/start', data: { turn: null, ...compaction } });
  const summarized = add({ type: 'compaction/summary', data: { ...compaction, shadowedRange: { start, end },
    shadowedSeqs: [start, end], shadowedTokenCount: 180, summary: [text(compacted)], provider: 'deepseek-official', model: 'deepseek-flash' } });
  add({ type: 'user/message', ...replace(start, end), sourceEventSeqs: [started, summarized, start, end],
    data: { id: 'checkpoint', role: 'user',
    source: { kind: 'compact-checkpoint', compactionId: compaction.compactionId }, content: [text(compacted)] } });
  add({ type: 'compaction/end', data: { turn: null, ...compaction } });
  add({ type: 'fixture/opaque', data: { purpose: 'unknown event' }, ignorable: true, surfaceOp: { opaque: true } });
  return events;
}

let requests = [];
let fixtureError;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const part of request) raw += part;
    const input = JSON.parse(raw);
    requests.push(input);
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(input));
  } catch (error) {
    fixtureError = error;
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents-home'),
  DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey,
  DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port });

async function run(data, model, { stock = false, resume = false } = {}) {
  const stockArgs = [];
  if (stock) {
    const patch = join(root, 'stock.patch.yml');
    await writeFile(patch, JSON.stringify([
      { id: 'session-title-llm', disabled: true },
      { id: 'agent-instructions', disabled: true },
      { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    ]));
    stockArgs.push(headless, '--profile', 'headless', '--patch', patch, ...(resume ? ['--session-id', session] : []), prompt);
  }
  const local = { ...env };
  if (!stock) {
    for (const key of Object.keys(local)) if (key.toLowerCase() === 'path') delete local[key];
    local.Path = '';
  }
  requests = [];
  fixtureError = undefined;
  const child = spawn(stock ? process.execPath : cli, stock ? stockArgs
    : ['run', '--data-dir', data, '--workspace', workspace, '--session', session, '--model', model, '--', prompt],
  { cwd: workspace, env: local, stdio: ['ignore', 'pipe', 'pipe'], timeout: 55_000 });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const [code, signal] = await once(child, 'close');
  assert.equal(code, 0, `Failed in ${root} (${signal})\n${stderr}\n${fixtureError ?? ''}`);
  assert.ifError(fixtureError);
  assert.equal(stdout.trim(), chunks.join(''));
  assert.equal(requests.length, 1);
  assert.equal(requests[0].model, model);
  if (!stock) assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
  return requests[0];
}

function log(data) {
  const result = spawnSync(cli, ['history', '--data-dir', data, '--session', session], { cwd: workspace, encoding: 'utf8' });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout).events;
}

const flash = 'deepseek-flash';
const inHistory = body => body.messages.filter(message => message.role === 'system' && message.content.every(block => block.type === 'text'));
const topLevel = body => typeof body.system === 'string' ? body.system : body.system?.map(block => block.text).join('');
try {
  const bootstrap = await run(join(root, 'bootstrap'), flash, { stock: true });
  const latest = topLevel(bootstrap);
  assert.ok(latest);
  const events = history(latest);
  const surface = foldSurface(events);
  assert.equal(surface.replacements.length, 3);
  const derived = surface.nodes.map(seq => deriveEventMessage(events[seq], surface.projectedMessages)).filter(Boolean);
  assert.deepEqual(derived.filter(message => message.role === 'system').map(message => message.content), [[text(retained)], [text(latest)]]);
  assert.deepEqual(derived[1].content, [text(compacted)]);
  const seed = join(root, 'seed');
  await withDshHistory(install, seed, 'zstd', store => writeHistory(store, session, workspace, events));
  const data = join(root, 'rust-flash');
  const proData = join(root, 'rust-pro');
  await cp(seed, data, { recursive: true });
  await cp(seed, proData, { recursive: true });

  const native = await run(data, flash);
  assert.equal(topLevel(native), retained);
  assert.deepEqual(inHistory(native), [{ role: 'system', content: [text(latest)] }]);
  const update = native.messages.findIndex(message => message.role === 'system');
  assert.equal(native.messages[update - 1].role, 'user');
  assert.equal(native.messages[update + 1].role, 'assistant');
  assert.deepEqual(native.messages[0].content.slice(0, 2), [text(compacted), derived[2].content[0]]);
  assert.deepEqual(log(data).slice(0, events.length), events);
  const pro = await run(proData, 'deepseek-v4-pro');
  assert.equal(topLevel(pro), latest);
  assert.deepEqual(inHistory(pro), []);
  assert.deepEqual(pro.messages, native.messages.filter(message => message.role !== 'system'));
  assert.deepEqual(log(proData).slice(0, events.length), events);

  const stock = await run(data, flash, { stock: true, resume: true });
  assert.equal(topLevel(stock), retained);
  assert.deepEqual(inHistory(stock), inHistory(native));
  assert.deepEqual(stock.messages.slice(0, update + 2), native.messages.slice(0, update + 2));
  const resumed = log(data);
  assert.deepEqual(resumed.slice(0, events.length), events);
  assert.deepEqual(resumed.filter(event => event.type === 'turn/end').slice(-2).map(event => event.data),
    [5, 6].map(turn => ({ turn, reason: { kind: 'completed' } })));
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}

const result = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), node: process.version,
  officialSurfaceFoldVerified: true, compactionReplacementVerified: true, opaqueEventIgnored: true,
  flashKeepsActiveUpdate: true, dormantUpdatesOmitted: true, proUsesLatestAsLeadingPrompt: true,
  originalReadAndWriteAfterRust: true, nativeWithEmptyPath: true };
const output = JSON.stringify(result, null, 2) + '\n';
if (report) await writeFile(report, output);
else process.stdout.write(output);
