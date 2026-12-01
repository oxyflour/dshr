import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, candidateArg, controlArg, report, count = '0'] = process.argv.slice(2);
assert.ok(installArg && candidateArg && controlArg, 'pass the locked installation and two Rust CLI builds');
const [installation, candidate, control] = [installArg, candidateArg, controlArg].map(path => resolve(path));
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const performanceOnly = process.env.DSHR_BENCH_DYNAMIC_PROMPT_ONLY === '1';
const require = createRequire(join(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-system-prompt/package.json').version, version);
assert.equal(require('@deepseek-ai/dsh-agent-loop/package.json').version, version);
const stockCli = join(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const scratch = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(scratch, { recursive: true });
const root = await mkdtemp(join(scratch, 'dshr-dynamic-prompt-'));
const workspace = join(root, 'workspace');
const home = join(root, 'dsh-home');
await mkdir(workspace);
await writeFile(join(workspace, '.git'), 'fixture marker');
const sessionId = 'prompt-fixture';
const flash = 'deepseek-flash';
const pro = 'deepseek-v4-pro';
const persona = (tag, model) => `Fixture persona ${tag} for ${model} on deepseek-official.`;
const marker = 'dshrPromptVersion';

let requests, fixtureErrors;
const server = createServer(async (request, reply) => {
  try {
    const at = performance.now();
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const block of request) raw += block;
    const body = JSON.parse(raw);
    const response = messagesAnswer(body);
    requests.push({ at, body });
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    fixtureErrors.push(error.message);
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const local = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(local, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents-home'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port, DSHR_BENCH_IPC: '1' });
const nativeEnv = Object.fromEntries(Object.entries(local).filter(([key]) => key.toLowerCase() !== 'path'));
nativeEnv.Path = '';
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);

async function run(label, { data = join(root, label), stock = false, old = false, resume,
  model = flash, tag = 'A', disabled = false, tool = false, readAllowed = false, unprofiled = false } = {}) {
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  await writeFile(patch, JSON.stringify([
    { id: 'agent-default-model', config: { provider: 'deepseek-official', model } },
    { id: 'agent-instructions', disabled: true },
    { id: 'session-title-llm', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off', maxTokens: 256 } },
    { id: 'system-prompt', disabled, config: { includeHarnessIdentity: false,
      personaPrefix: `Fixture persona ${tag} for {{model}} on {{provider}}.` } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: installation, dshProfile: { name: 'headless', home, patches: [patch] } }));
  const executable = stock ? process.execPath : old ? control : candidate;
  const args = stock ? [stockCli, '--profile', 'headless', '--patch', patch,
    ...(resume ? ['--session-id', resume] : []), prompt]
    : ['run', ...(unprofiled ? ['--data-dir', data, '--model', model] : ['--profile', profile]),
      '--workspace', workspace, '--session', resume ?? sessionId,
      ...(readAllowed ? ['--allow-tool', 'read'] : tool ? ['--fs-read'] : []), '--', prompt];
  requests = [];
  fixtureErrors = [];
  let stdout = '', stderr = '';
  const start = performance.now();
  const child = spawn(meter ?? executable, meter ? [executable, ...args] : args,
    { cwd: workspace, env: stock ? local : nativeEnv, stdio: ['ignore', 'pipe', 'pipe'], timeout: 55000 });
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [code, signal] = await once(child, 'close');
  const elapsedMs = performance.now() - start;
  assert.equal(code, 0, `${label} in ${root} (${signal})\n${stderr}\n${fixtureErrors.join('\n')}`);
  assert.deepEqual(fixtureErrors, []);
  assert.equal(stdout.trim(), chunks.join(''));
  assert.equal(requests.length, 1);
  assert.equal(requests[0].body.model, model);
  if (!stock) assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
  const stats = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  return { data, body: requests[0].body, timing: { firstMs: requests[0].at - start, elapsedMs,
    ...(stats && { tree: JSON.parse(stats.slice('DSHR_PROCESS_TREE '.length)) }) } };
}
function inspect(...args) {
  const result = spawnSync(candidate, args, { cwd: workspace, env: nativeEnv, encoding: 'utf8',
    timeout: 20000, maxBuffer: 24 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}
const events = (data, id = sessionId) => inspect('history', '--data-dir', data, '--session', id).events;
const system = rows => rows.filter(event => event.type === 'system/message');
const context = rows => rows.filter(event => event.type === 'request/header');
const text = event => event.data.message.content.map(block => block.text).join('');
const leading = body => typeof body.system === 'string' ? body.system : body.system?.map(block => block.text).join('');
const updates = body => body.messages.filter(message => message.role === 'system')
  .flatMap(message => message.content).filter(block => block.type === 'text').map(block => block.text);
const checkReplace = (event, seq) => {
  assert.deepEqual(event.surfaceOp, { op: 'replace', startSeq: seq, endSeq: seq });
  assert.deepEqual(event.sourceEventSeqs, [seq]);
};

async function interop() {
  const first = await run('rust-first');
  const data = first.data;
  const head = system(events(data))[0];
  assert.equal(head.data[marker], 1);
  assert.equal(leading(first.body), persona('A', flash));
  const second = await run('rust-change', { data, tag: 'B' });
  const tail = system(events(data))[1];
  assert.equal(tail.surfaceOp, 'append');
  assert.equal(tail.data[marker], 1);
  const sameTurn = events(data).find(event => event.seq === tail.seq + 1);
  assert.equal(sameTurn.type, 'user/message');
  assert.equal(sameTurn.data.source.kind, 'user');
  assert.equal(leading(second.body), persona('A', flash));
  assert.deepEqual(updates(second.body), [persona('B', flash)]);
  await run('rust-unchanged', { data, tag: 'B' });
  assert.equal(system(events(data)).length, 2);
  const changedTool = await run('rust-changed-tool', { data, tag: 'B', tool: true });
  assert.equal(context(events(data)).at(-1).data.startsSeries, undefined);
  assert.ok(changedTool.body.tools.some(tool => tool.name === 'read' && tool.defer_loading === true));
  assert.deepEqual(system(events(data)), [head, tail]);

  const stock = await run('stock-first', { stock: true });
  const stockId = inspect('list', '--data-dir', stock.data)[0].header.id;
  const stockHead = system(events(stock.data, stockId))[0];
  const stockB = await run('stock-change', { stock: true, data: stock.data, resume: stockId, tag: 'B' });
  const stockTail = system(events(stock.data, stockId))[1];
  assert.equal(stockTail.surfaceOp, 'append');
  assert.ok(leading(stockB.body).includes(persona('A', flash)));
  assert.ok(updates(stockB.body).some(value => value.includes(persona('B', flash))));

  const switched = await run('rust-pro', { data, model: pro, tag: 'B', tool: true });
  const modes = system(events(data));
  assert.equal(modes.length, 4);
  checkReplace(modes[2], tail.seq);
  checkReplace(modes[3], head.seq);
  assert.deepEqual(modes[2].data.message.content, []);
  assert.equal(leading(switched.body), persona('B', pro));
  assert.deepEqual(updates(switched.body), []);
  assert.equal(context(events(data)).at(-1).data.startsSeries, true);
  const stockPro = await run('stock-pro', { stock: true, data: stock.data, resume: stockId, model: pro, tag: 'B' });
  const stockRewrites = system(events(stock.data, stockId)).slice(2);
  assert.equal(stockRewrites.length, 2);
  checkReplace(stockRewrites[0], stockTail.seq);
  checkReplace(stockRewrites[1], stockHead.seq);
  assert.deepEqual(stockRewrites[0].data.message.content, []);
  assert.ok(leading(stockPro.body).includes(persona('B', pro)));
  assert.deepEqual(updates(stockPro.body), []);

  const cleared = await run('rust-clear', { data, model: pro, tag: 'B', tool: true, disabled: true });
  assert.equal(leading(cleared.body), undefined);
  assert.deepEqual(updates(cleared.body), []);
  const removed = system(events(data)).at(-1);
  checkReplace(removed, modes[3].seq);
  assert.deepEqual(removed.data.message.content, []);
  await run('rust-still-clear', { data, model: pro, tool: true, disabled: true });
  assert.equal(system(events(data)).at(-1).seq, removed.seq);
  const reopened = await run('rust-restore', { data, tag: 'C' });
  assert.equal(leading(reopened.body), persona('C', flash));
  assert.deepEqual(updates(reopened.body), []);
  const native = system(events(data));
  checkReplace(native.at(-1), removed.seq);
  await run('rust-without-profile', { data, unprofiled: true });
  assert.deepEqual(system(events(data)), native);

  const original = await run('stock-adopts-rust', { stock: true, data, resume: sessionId, tag: 'D' });
  const adopted = system(events(data));
  assert.deepEqual(adopted.slice(0, native.length), native);
  assert.ok(adopted.length > native.length);
  assert.equal(adopted.at(-1).data[marker], undefined);
  assert.ok([leading(original.body), ...updates(original.body)].some(value => value?.includes(persona('D', flash))));
  const transferred = await run('rust-keeps-stock-text', { data, tag: 'E' });
  assert.deepEqual(system(events(data)), adopted);
  assert.ok([leading(transferred.body), ...updates(transferred.body)].some(value => value?.includes(persona('D', flash))));
  assert.ok([leading(transferred.body), ...updates(transferred.body)].every(value => !value?.includes(persona('E', flash))));

  const legacy = await run('legacy-from-previous-rust', { old: true });
  const previous = system(events(legacy.data));
  assert.equal(previous[0].data[marker], undefined);
  const adoptedLegacy = await run('rust-keeps-legacy-text', { data: legacy.data, tag: 'E' });
  assert.deepEqual(system(events(legacy.data)), previous);
  assert.equal(leading(adoptedLegacy.body), persona('A', flash));

  const separate = await run('rust-before-grant');
  const oldHead = system(events(separate.data))[0];
  const granted = await run('rust-grant-adds-guidance', { data: separate.data, readAllowed: true });
  const grant = system(events(separate.data)).at(-1);
  assert.equal(grant.surfaceOp, 'append');
  assert.equal(leading(granted.body), text(oldHead));
  assert.match(text(grant), /Use the read tool/);
  assert.deepEqual(updates(granted.body), [text(grant)]);
  assert.equal(context(events(separate.data)).at(-1).data.startsSeries, undefined);
  return head;
}

async function benchmark(head) {
  const seeded = join(root, 'seed');
  const priorTurns = 1000;
  const prior = completedTextHistory(priorTurns);
  prior.splice(2, 0, head);
  const seed = prior.map((event, seq) => ({ ...event, seq, time: historyTime + seq }));
  await withDshHistory(installation, seeded, 'zstd', store => writeHistory(store, sessionId, workspace, seed));
  const warmups = trials > 1 ? 2 : 0;
  const delay = 125;
  const samples = {};
  for (const scenario of ['cold', 'resume']) {
    samples[scenario] = [];
    for (let i = 0; i < trials + warmups; i++) {
      const pair = {};
      const bodies = {};
      for (const role of i % 2 ? ['old', 'candidate'] : ['candidate', 'old']) {
        const label = `bench-${scenario}-${i}-${role}`;
        const data = join(root, label);
        if (scenario === 'resume') await cp(seeded, data, { recursive: true });
        await setTimeout(delay);
        const { body, timing } = await run(label, { data, old: role === 'old' });
        assert.equal(leading(body), persona('A', flash));
        assert.deepEqual(updates(body), []);
        const log = events(data);
        assert.deepEqual(log.slice(0, scenario === 'resume' ? seed.length : 0), scenario === 'resume' ? seed : []);
        assert.equal(system(log).length, 1);
        assert.equal(log.at(-1).data.reason.kind, 'completed');
        bodies[role] = body;
        pair[role] = timing;
      }
      assert.deepEqual(bodies.old, bodies.candidate);
      if (i >= warmups) samples[scenario].push(pair);
    }
  }
  const quantile = (values, q) => values.toSorted((a, b) => a - b)[Math.ceil(values.length * q) - 1];
  const summaries = Object.fromEntries(Object.entries(samples).map(([scene, pairs]) => [scene, Object.fromEntries(
    ['firstMs', 'elapsedMs'].map(key => [key, Object.fromEntries(['old', 'candidate'].map(role => {
      const values = pairs.map(pair => pair[role][key]);
      return [role, { p50: quantile(values, .5), p95: quantile(values, .95) }];
    }))]),
  )]));
  return { priorTurns, trials, warmups, delay, sameModelRequestJson: true, pureRustWithEmptyPath: true, summaries, samples };
}

let performanceEvidence;
try {
  const head = performanceOnly
    ? system(events((await run('benchmark-reference')).data))[0]
    : await interop();
  if (trials) performanceEvidence = await benchmark(head);
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
const digest = async path => createHash('sha256').update(await readFile(path)).digest('hex');
const result = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: await digest(candidate), controlCliSha256: await digest(control), node: process.version,
  hardware: { arch: arch(), windows: release(), cpu: cpus()[0]?.model },
  ...(performanceOnly ? { performanceOnly: true } : {
    flashAppendMatchesOriginal: true, proRewriteMatchesOriginal: true, prefixUnchangedWhenEffectivePromptUnchanged: true,
    flashAppendsWhenToolGuidanceChanges: true, disabledPromptClearedAndReenabled: true,
    originalAdoptsManagedSession: true, originalAndLegacyPromptsPreserved: true,
  }),
  nativeWithEmptyPath: true, ...(performanceEvidence && { performance: performanceEvidence }) };
const output = JSON.stringify(result, null, 2) + '\n';
if (report) await writeFile(report, output);
else process.stdout.write(output);
