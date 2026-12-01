import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, cliArg, report, mode = 'compare', count = '21'] = process.argv.slice(2);
assert.ok(installArg && cliArg && ['stock', 'refresh', 'compare', 'bench'].includes(mode));
const install = resolve(installArg);
const cli = resolve(cliArg);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-session-title', 'dsh-session-title-first-prompt-llm', 'dsh-session-title-llm']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const root = await mkdtemp(join(process.env.DSHR_BENCH_ROOT ?? tmpdir(), 'dshr-auto-title-'));
const workspace = join(root, 'workspace');
const home = join(root, 'home');
await mkdir(workspace);
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const stockCli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey });

const prompt = 'Check title behavior with this fixture.';
const nextPrompt = 'Resume without another automatic title.';
const expectedTitle = 'Title fixture 中文';
const titleProvider = 'session-title-first-prompt-llm';
const inputPrefix = 'Generate the session title from this JSON array of human messages:\n';
let scenario;
const server = createServer(async (request, reply) => {
  const current = scenario;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    const text = body.messages[0]?.content?.find(block => block.type === 'text')?.text;
    const auxiliary = text?.startsWith(inputPrefix);
    if (auxiliary) {
      current.auxiliary.push(body);
      current.verifyAudit?.();
      let response = messagesAnswer(body, 'text', workspace, false, inputPrefix.slice(0, -1))
        .replace(chunks[0], '\\n**' + expectedTitle + '**\\r\\n').replace(chunks[1], 'discarded line');
      if (current.rejected) response = response.replace('end_turn', 'max_tokens');
      if (current.auxDelay) await setTimeout(current.auxDelay);
      reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
    } else {
      current.firstMain ??= performance.now();
      current.main.push(body);
      const response = messagesAnswer(body, 'text', workspace, false, JSON.stringify(current.input.trim()).slice(1, -1));
      await setTimeout(current.mainDelay);
      reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
    }
  } catch (error) {
    current.errors.push(error.message);
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
env.DEEPSEEK_BASE_URL = 'http://127.0.0.1:' + server.address().port;

function history(data, id) {
  const result = spawnSync(cli, ['history', '--data-dir', data, '--session', id],
    { cwd: workspace, env, timeout: 15_000, encoding: 'utf8', maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout).events;
}

async function run(label, stock, { data = join(root, label), id, input = prompt, disabled = false,
  maxInputBytes = 4096, mainDelay = 900, rejected = false, auxDelay = 0, instructions = false, measure = false,
  fallbackConfig } = {}) {
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  await writeFile(patch, JSON.stringify([
    ...(!instructions ? [{ id: 'agent-instructions', disabled: true }] : []),
    ...(fallbackConfig ? [{ id: 'session-title', config: fallbackConfig }] : []),
    ...(disabled || maxInputBytes !== 4096 ? [{ id: 'session-title-llm', disabled,
      config: { targetWords: 5, targetCjkCharacters: 10, maxInputBytes, maxOutputTokens: 4096, timeoutMs: 60000 } }] : []),
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { reasoningEffort: 'off' } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const flags = [...(id ? ['--session-id', id] : []), '--json', '--', input];
  const args = stock ? [stockCli, '--profile', 'headless', '--patch', patch, ...flags]
    : ['headless', '--profile', profile, ...flags];
  scenario = { auxiliary: [], main: [], errors: [], input, mainDelay, rejected, auxDelay };
  const start = performance.now();
  const program = stock ? process.execPath : cli;
  const wrapper = measure && meter;
  const child = spawn(wrapper || program, wrapper ? [program, ...args] : args,
    { cwd: workspace, env, timeout: 35_000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [code, signal] = await once(child, 'close');
  const totalMs = performance.now() - start;
  assert.equal(code, 0, `${label} (${signal}) in ${root}\n${stderr}\n${scenario.errors.join('\n')}`);
  assert.deepEqual(scenario.errors, [], label);
  assert.equal(scenario.main.length, 1, label);
  assert.ok(!stdout.includes(fixtureKey) && !stderr.includes(fixtureKey));
  const output = stdout.trim().split('\n').map(line => JSON.parse(line));
  assert.equal(output.at(-1).text, chunks.join(''));
  assert.equal(output.at(-1).reason.kind, 'completed');
  const session = output[0].sessionId;
  if (id) assert.equal(session, id);
  const stats = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (wrapper) assert.ok(stats, stderr);
  return { session, data, events: history(data, session), requests: scenario.auxiliary, stderr, totalMs,
    firstMainMs: scenario.firstMain - start,
    ...(stats && { tree: JSON.parse(stats.slice('DSHR_PROCESS_TREE '.length)) }) };
}

async function titleCommand(data, id, change, { rejected = false, code = 0 } = {}) {
  const patch = join(root, 'explicit-title.patch.yml');
  const profile = join(root, 'explicit-title.json');
  await writeFile(patch, JSON.stringify([{ id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } }]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const before = history(data, id).length;
  scenario = { auxiliary: [], main: [], errors: [], rejected, verifyAudit() {
    const added = history(data, id).slice(before);
    assert.equal(added.at(-1)?.type, 'session/title-llm-request');
  } };
  const child = spawn(cli, ['title', '--profile', profile, '--session', id, ...change],
    { cwd: workspace, env, timeout: 35_000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [exit, signal] = await once(child, 'close');
  assert.equal(exit, code, `${change[0]} (${signal}) in ${root}\n${stderr}`);
  assert.deepEqual(scenario.errors, []);
  assert.equal(scenario.main.length, 0);
  assert.equal(scenario.auxiliary.length, Number(change[0] === '--refresh'));
  assert.ok(!stdout.includes(fixtureKey) && !stderr.includes(fixtureKey));
  return { events: history(data, id), output: code === 0 ? JSON.parse(stdout) : stderr, requests: scenario.auxiliary };
}

function check(result, { outcome, request }) {
  const titles = result.events.filter(event => event.type === 'session/title');
  const audit = result.events.filter(event => event.type === 'session/title-llm-request');
  const first = result.events.find(event => event.type === 'user/message' && event.data.source.kind === 'user');
  assert.deepEqual(titles.map(event => event.data.source.kind), outcome ? ['fallback', 'provider'] : ['fallback'],
    `${result.data}: ${result.requests.length} model calls and ${audit.length} audit events\n${result.stderr}`);
  assert.equal(titles[0].data.title, 'Check title behavior with this');
  assert.deepEqual(titles[0].data.messageSeqs, [first.seq]);
  assert.equal(result.requests.length, Number(request));
  assert.equal(audit.length, Number(request));
  if (request) {
    const route = audit[0].data.route;
    assert.equal(route.provider, 'deepseek-official');
    assert.equal(route.model, result.requests[0].model);
    assert.deepEqual(audit[0].data.messageSeqs, [first.seq]);
    assert.equal(audit[0].data.titleProvider, titleProvider);
    assert.equal(audit[0].data.maxTokens, 4096);
    const input = audit[0].data.messages[0].content[0].text;
    assert.ok(input.startsWith(inputPrefix));
    assert.deepEqual(JSON.parse(input.slice(inputPrefix.length)), [{ seq: first.seq, text: prompt }]);
    if (outcome) {
      assert.equal(titles[1].data.title, expectedTitle);
      assert.deepEqual(titles[1].data.messageSeqs, [first.seq]);
      assert.deepEqual(titles[1].data.source, { kind: 'provider', provider: titleProvider, model: route });
    }
  }
  return { events: result.events.map(event => event.type),
    title: titles.at(-1).data, auxiliary: result.requests.length, totalMs: result.totalMs };
}

async function benchmark() {
  const pairs = Number(count);
  assert.ok(Number.isSafeInteger(pairs) && pairs >= 1);
  const mainDelay = Number(process.env.DSHR_BENCH_MAIN_DELAY_MS ?? 900);
  assert.ok(Number.isSafeInteger(mainDelay) && mainDelay >= 0 && mainDelay <= 10000);
  const warmup = pairs > 1 ? 2 : 0;
  await writeFile(join(workspace, '.git'), 'Synthetic project root for bundled workspace instructions.\n');
  await writeFile(join(workspace, 'AGENTS.md'), 'Use English for the synthetic workspace fixture.\n');
  const samples = [];
  for (let i = -warmup; i < pairs; i++) {
    const pair = {};
    for (const stock of i % 2 === 0 ? [true, false] : [false, true]) {
      const key = stock ? 'official' : 'dshr';
      const result = await run(`${key}-bench-${i}`, stock, { instructions: true, measure: true, mainDelay });
      check(result, { outcome: true, request: true });
      pair[key] = { totalMs: result.totalMs, firstMainMs: result.firstMainMs, tree: result.tree };
      await setTimeout(125);
    }
    if (i >= 0) samples.push(pair);
  }
  const distribution = values => {
    const sorted = [...values].sort((a, b) => a - b);
    return { p50: sorted[Math.ceil(sorted.length * 0.5) - 1], p95: sorted[Math.ceil(sorted.length * 0.95) - 1] };
  };
  const summary = Object.fromEntries(['official', 'dshr'].map(key => [key, {
    totalMs: distribution(samples.map(pair => pair[key].totalMs)),
    firstMainMs: distribution(samples.map(pair => pair[key].firstMainMs)),
    ...(meter && { peakCommitBytes: distribution(samples.map(pair => pair[key].tree.peakCommitBytes)) }),
  }]));
  const evidence = { baseline: version, node: process.version, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    platform: process.platform, arch: arch(), windowsBuild: release(), processor: cpus()[0].model,
    mode, pairs, warmup, mainDelayMs: mainDelay, titleEnabled: true, workspaceInstructionsEnabled: true, summary, samples };
  if (report) await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify({ pairs, summary }));
}

async function interop() {
  const results = {};
  for (const [kind, stock] of [['official', true], ...(mode === 'compare' ? [['dshr', false]] : [])]) {
    const first = await run(kind + '-first', stock);
    results[kind] = { first: check(first, { outcome: true, request: true }) };
    for (const [name, settings, request] of [
      ['rejected', { rejected: true }, true], ['disabled', { disabled: true }, false],
      ['input-limit', { maxInputBytes: 30 }, false],
    ]) {
      const result = await run(kind + '-' + name, stock, settings);
      results[kind][name] = check(result, { outcome: false, request });
    }
    const resumed = await run(kind + '-resume', mode === 'compare' ? !stock : stock,
      { data: first.data, id: first.session, input: nextPrompt, mainDelay: 0 });
    assert.equal(resumed.requests.length, 0);
    assert.deepEqual(resumed.events.slice(0, first.events.length), first.events);
    results[kind].resume = { auxiliary: 0, prefixPreserved: true };
    if (mode === 'compare') {
      const slowTitle = await run(kind + '-slow-title', stock, { auxDelay: 5000 });
      results[kind].slowTitle = check(slowTitle, { outcome: false, request: true });
      assert.equal(slowTitle.events.at(-1).type, 'turn/end');
      const unicode = await run(kind + '-fallback-unicode', stock, { disabled: true, mainDelay: 0,
        input: ' \u200b\x1b[31m你😀\x1b[0m\u00a0一二\x1b]hidden\x07尾巴',
        fallbackConfig: { fallbackMaxWords: 2, fallbackMaxBytes: 10, maxTitleBytes: 80 } });
      assert.equal(unicode.requests.length, 0);
      const fallback = unicode.events.find(event => event.type === 'session/title');
      assert.equal(fallback?.data.title, '你😀');
      results[kind].unicodeFallback = fallback.data.title;
    }
  }
  if (mode !== 'stock') {
    const original = await run('refresh-source', true, { disabled: true, mainDelay: 0 });
    const refresh = await titleCommand(original.data, original.session, ['--refresh']);
    assert.deepEqual(refresh.events.slice(0, original.events.length), original.events);
    assert.equal(refresh.output.title, expectedTitle);
    check(refresh, { outcome: true, request: true });
    const renamed = await titleCommand(original.data, original.session, ['--rename', 'Manually pinned 中文']);
    assert.deepEqual(renamed.output.source, { kind: 'user' });
    assert.equal(renamed.output.title, 'Manually pinned 中文');
    const failure = await titleCommand(original.data, original.session, ['--refresh'], { rejected: true, code: 1 });
    assert.match(failure.output, /title output reached maxOutputTokens/);
    assert.deepEqual(failure.events.slice(0, renamed.events.length), renamed.events);
    assert.deepEqual(failure.events.slice(renamed.events.length).map(event => event.type), ['session/title-llm-request']);
    const renewed = await titleCommand(original.data, original.session, ['--refresh']);
    assert.equal(renewed.output.title, expectedTitle);
    assert.deepEqual(renewed.events.slice(failure.events.length).map(event => event.type),
      ['session/title-llm-request', 'session/title']);
    const resumed = await run('explicit-title-official-resume', true,
      { data: original.data, id: original.session, input: nextPrompt, mainDelay: 0 });
    assert.equal(resumed.requests.length, 0);
    assert.deepEqual(resumed.events.slice(0, renewed.events.length), renewed.events);
    results.explicit = { refreshed: refresh.output, renamed: renamed.output, failedRefreshKeptPin: true,
      unpinned: renewed.output, auditFlushedBeforeRequest: true, prefixPreserved: true, resumedWithOfficial: true };
  }
  const evidence = { baseline: version, node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), mode, cases: results };
  if (report) await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence));
}

try {
  if (mode === 'bench') await benchmark();
  else await interop();
} finally {
  server.closeAllConnections();
  server.close();
}
