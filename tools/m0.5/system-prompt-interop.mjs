import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, candidateArg, previousArg, report, count = '21'] = process.argv.slice(2);
assert.ok(installArg && candidateArg && previousArg);
const [installation, cli, control] = [installArg, candidateArg, previousArg].map(path => resolve(path));
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const require = createRequire(join(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-system-prompt/package.json').version, version);
const headless = join(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(base, { recursive: true });
const root = mkdtempSync(join(base, 'dshr-system-prompt-'));
const workspace = join(root, 'workspace');
const childDir = join(workspace, 'child');
const home = join(root, 'home');
mkdirSync(childDir, { recursive: true });
writeFileSync(join(workspace, '.git'), 'fixture marker');
const offline = join(root, 'model.json');
writeFileSync(offline, JSON.stringify([{ text: chunks }]));
const permissions = ['read', 'write', 'edit', 'glob', 'grep', 'working_directory'];
const persistent = 'prompt-fixture';

let current;
let errors = [];
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let input = '';
    for await (const block of request) input += block;
    const body = JSON.parse(input);
    current.requests.push({ body, time: performance.now() });
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(body, current.workload, workspace));
  } catch (error) {
    errors.push(String(error));
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(key.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents-home'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port, DSHR_BENCH_IPC: '1' });
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
function inspect(...args) {
  const result = spawnSync(cli, args, { cwd: workspace, env, encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}
function events(data) {
  const sessions = inspect('list', '--data-dir', data);
  assert.equal(sessions.length, 1);
  return inspect('history', '--data-dir', data, '--session', sessions[0].header.id).events;
}
const system = rows => rows.filter(event => event.type === 'system/message');
const snapshots = rows => rows.filter(event => event.type === 'user/message' && event.data.source.kind === 'runtime-context');
const promptOf = record => record.data.message.content.map(block => block.text).join('');
const directoryOf = snapshot => snapshot.data.source.sections.find(section => section.name === 'working-directory:current');
const directorySection = path => ({ name: 'working-directory:current', text: `Current working directory: ${JSON.stringify(path)}.` });
const requestText = request => request.messages.flatMap(({ content }) => content).filter(block => block.type === 'text').map(block => block.text);

async function run(kind, label, options = {}) {
  const { data = join(root, label), session = persistent, config, disabled = false, directory = true, tools = permissions,
    workload = 'text', resume = false, noPath = false, scripted = false, status = 0, unprofiled = false, flags = [] } = options;
  const before = kind === 'previous';
  const original = kind === 'headless';
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  writeFileSync(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    ...((config || disabled) ? [{ id: 'system-prompt', disabled, ...(config && { config }) }] : []),
    ...(!directory ? [{ id: 'working-directory', disabled: true }] : []),
  ]));
  writeFileSync(profile, JSON.stringify({ dataDir: data, dshInstall: installation,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const executable = original ? process.execPath : before ? control : cli;
  const args = original
    ? [headless, '--profile', 'headless', '--patch', patch, ...(resume ? ['--session-id', session] : []), prompt]
    : ['run', ...(unprofiled ? ['--data-dir', data] : ['--profile', profile]), '--session', session, '--workspace', workspace,
      ...(scripted ? ['--script', offline] : []), ...tools.flatMap(name => ['--allow-tool', name]), ...flags, '--', prompt];
  const local = { ...env };
  if (noPath) {
    for (const key of Object.keys(local)) if (key.toLowerCase() === 'path') delete local[key];
    local.Path = '';
  }
  current = { requests: [], workload };
  errors = [];
  const start = performance.now();
  const shell = spawn(meter || executable, meter ? [executable, ...args] : args,
    { cwd: workspace, env: local, stdio: ['ignore', 'pipe', 'pipe'], timeout: 55000 });
  let stdout = '';
  let stderr = '';
  shell.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  shell.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const [exit, signal] = await once(shell, 'close');
  const end = performance.now();
  assert.equal(exit, status, `${label} in ${root} exited by ${signal}\n${stderr}\n${errors.join('\n')}`);
  assert.deepEqual(errors, []);
  assert.equal(current.requests.length, scripted || status ? 0 : workload === 'text' ? 1 : 2);
  if (status === 0) assert.equal(stdout.trim(), chunks.join(''));
  const marked = prefix => stderr.split(/\r?\n/).filter(line => line.startsWith(prefix)).map(line => JSON.parse(line.slice(prefix.length)));
  return { data, stderr, requests: current.requests.map(({ body }) => body), timing: {
    elapsedMs: end - start, firstMs: current.requests[0]?.time - start, workers: original ? undefined : marked('DSHR_NODE_IPC ').length,
    tree: marked('DSHR_PROCESS_TREE ')[0],
  } };
}

const regressionOnly = process.env.DSHR_BENCH_PROMPT_REGRESSION_ONLY === '1';
const comparisons = regressionOnly ? [['regression', 'previous']] : [['official', 'headless'], ['regression', 'previous']];
const samples = Object.fromEntries(comparisons.map(([name]) => [name, []]));
const warmups = trials === 1 ? 0 : 2;
async function verifyInterop() {
  const native = await run('rust', 'native-switch', { workload: 'directory-switch', noPath: true });
  const stock = await run('headless', 'official-switch', { workload: 'directory-switch' });
  const nativeEvents = events(native.data);
  const nativeSystem = system(nativeEvents);
  const stockSystem = system(events(stock.data));
  const rendered = promptOf(nativeSystem[0]);
  assert.equal(nativeSystem.length, 1);
  assert.ok(nativeSystem[0].seq < nativeEvents.find(event => event.type === 'user/message').seq);
  assert.equal(native.timing.workers, 0);
  const sections = rendered.split('\n\n');
  assert.equal(sections.length, 7);
  assert.equal(sections[0], 'You are an AI agent powered by DeepSeek Harness.');
  assert.equal(sections[1], 'You are a coding agent powered by the deepseek-flash model.');
  const stockSections = promptOf(stockSystem[0]).split('\n\n');
  assert.deepEqual(stockSections.filter(text => sections.includes(text)), sections);
  const runtime = snapshots(nativeEvents);
  assert.equal(runtime.length, 2);
  assert.deepEqual(runtime.map(directoryOf), [workspace, childDir].map(directorySection));
  assert.deepEqual(snapshots(events(stock.data)).map(directoryOf), runtime.map(directoryOf));
  assert.match(runtime[1].data.content[0].text, /It replaces earlier versions/);
  for (const [index, body] of native.requests.entries()) {
    assert.deepEqual(body.system, [{ type: 'text', text: rendered }]);
    assert.ok(requestText(body).includes(runtime[index].data.content[0].text));
  }
  await run('rust', 'resume', { data: native.data });
  assert.equal(system(events(native.data)).length, 1);
  assert.equal(snapshots(events(native.data)).length, 2);
  const exported = join(root, 'adopt-native');
  inspect('export-headless', '--data-dir', native.data, '--session', persistent, '--output-data-dir', exported);
  await run('headless', 'resume-native-head', { data: exported, resume: true });
  assert.equal(promptOf(system(events(exported))[0]), rendered);
  const upstreamId = inspect('list', '--data-dir', stock.data)[0].header.id;
  const adopted = await run('rust', 'adopt-original-head', { data: stock.data, session: upstreamId });
  assert.deepEqual(system(events(adopted.data)), stockSystem);
  assert.deepEqual(adopted.requests[0].system, [{ type: 'text', text: promptOf(stockSystem[0]) }]);

  const custom = { includeHarnessIdentity: false, includeRuntimeContext: false,
    personaPrefix: 'Fixture persona for {{model}} on {{provider}}.', personaSuffix: 'Fixture closing text {{',
    toolOrder: ['working_directory', '<unlisted-tools>', 'read'] };
  const customRust = await run('rust', 'custom', { config: custom, tools: ['working_directory', 'read'] });
  const customStock = await run('headless', 'custom-headless', { config: custom });
  const customEvents = events(customRust.data);
  const customText = promptOf(system(customEvents)[0]);
  const expected = customText.split('\n\n');
  assert.equal(expected.length, 3);
  assert.ok(!customText.includes('You are an AI agent powered by DeepSeek Harness.'));
  assert.deepEqual(promptOf(system(events(customStock.data))[0]).split('\n\n').filter(text => expected.includes(text)), expected);
  assert.deepEqual(customRust.requests[0].tools.map(({ name }) => name), ['working_directory', 'count_chars', 'read']);
  assert.deepEqual(snapshots(customEvents).map(directoryOf), [directorySection(workspace)]);
  assert.deepEqual(snapshots(events(customStock.data)).map(directoryOf), [directorySection(workspace)]);
  const disallowed = await run('rust', 'denied-guidance', { tools: [], flags: ['--fs-read', '--fs-search'], scripted: true });
  assert.equal(promptOf(system(events(disallowed.data))[0]).split('\n\n').length, 2);
  const cleared = await run('rust', 'cleared', { data: customRust.data, config: custom, tools: [], directory: false });
  assert.deepEqual(snapshots(events(cleared.data)).at(-1).data.source.sections, []);
  assert.ok(requestText(cleared.requests[0]).some(text => text.includes('Current runtime context: none.')));
  await run('rust', 'unchanged-cleared', { data: customRust.data, config: custom, tools: [], directory: false });
  assert.equal(snapshots(events(customRust.data)).length, 2);
  const disabled = await run('rust', 'disabled', { disabled: true, tools: [], noPath: true, scripted: true });
  assert.equal(promptOf(system(events(disabled.data))[0]), '');
  assert.equal(snapshots(events(disabled.data)).length, 0);
  const legacy = await run('rust', 'legacy', { tools: [], noPath: true, scripted: true, unprofiled: true });
  await run('rust', 'legacy-profile', { data: legacy.data, tools: [], scripted: true });
  assert.equal(system(events(legacy.data)).length, 1);
  assert.equal(promptOf(system(events(legacy.data))[0]), '');
  const unknown = await run('rust', 'unknown', { config: { personaPrefix: '{{unknown}}' }, tools: [], status: 1, scripted: true });
  assert.match(unknown.stderr, /unknown prompt variable/);
  const malformed = await run('rust', 'malformed', { config: { personaSuffix: '{{invalid name}}' }, tools: [], status: 1, scripted: true });
  assert.match(malformed.stderr, /malformed prompt variable/);
  const badOrder = await run('rust', 'bad-order', { config: { toolOrder: ['read', 'read'] }, tools: [], status: 1, scripted: true });
  assert.match(badOrder.stderr, /duplicate system-prompt.toolOrder/);
  return rendered;
}

try {
  let rendered = regressionOnly ? undefined : await verifyInterop();
  for (const [name, other] of comparisons) {
    for (let i = 0; i < warmups + trials; i++) {
      const pair = {};
      for (const kind of i % 2 ? [other, 'rust'] : ['rust', other]) {
        if (regressionOnly) await setTimeout(100);
        const result = await run(kind, `bench-${name}-${kind}-${i}`, { workload: 'directory' });
        const saved = events(result.data);
        assert.equal(system(saved).length, 1);
        assert.equal(saved.find(event => event.type === 'tool/result').data.message.content[0].text, workspace);
        if (kind === 'rust') {
          const actual = promptOf(system(saved)[0]);
          assert.match(actual, /You are a coding agent powered by the deepseek-flash model\./);
          rendered ??= actual;
          assert.equal(actual, rendered);
          assert.equal(result.timing.workers, 0);
          assert.deepEqual(snapshots(saved).map(directoryOf), [directorySection(workspace)]);
        } else if (kind === 'previous') {
          assert.equal(promptOf(system(saved)[0]), '');
          assert.equal(result.timing.workers, 0);
        }
        pair[kind] = result.timing;
      }
      if (i >= warmups) samples[name].push(pair);
    }
  }
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
const quantile = (values, fraction) => values.toSorted((a, b) => a - b)[Math.ceil(values.length * fraction) - 1];
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const summaries = Object.fromEntries(Object.entries(samples).map(([name, rows]) => [name,
  Object.fromEntries(Object.keys(rows[0]).map(kind => [kind,
    Object.fromEntries(['firstMs', 'elapsedMs'].map(metric => [metric, {
      p50: quantile(rows.map(row => row[kind][metric]), .50), p95: quantile(rows.map(row => row[kind][metric]), .95),
    }])),
  ])),
]));
const output = JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', cliSha256: sha(cli), controlCliSha256: sha(control),
  node: process.version, platform: process.platform, arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model,
  trials, warmups, ...(regressionOnly ? { beforeAfterOnly: true, interRunDelayMs: 100 } : {
    originalSupportedSectionsMatch: true, toolOrderVerified: true, initialAndChangedCwdMatchOriginal: true,
    contextClearsWithoutDuplication: true, preservesExistingSystemHead: true, profileDisableAndInvalidTemplatesVerified: true,
    originalAndNativeHistoriesCrossReadable: true,
  }), nativeProfileWithNoNode: true, comparableFeatureSet: false, summaries, samples }, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
else process.stdout.write(output);
