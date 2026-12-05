import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH installation and DSHR executable');
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
const upstream = require.resolve('@deepseek-ai/dsh/package.json');
assert.equal(require(upstream).version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/cordis/package.json').version, '4.1.0');
const stock = join(dirname(upstream), require(upstream).bin.dsh);
const resolveModule = name => pathToFileURL(require.resolve(`@deepseek-ai/${name}`)).href;
const { initProfile } = await import(resolveModule('dsh-app-boot'));
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const root = await mkdtemp(join(parent, 'dshr-shared-cordis-'));
const workspace = join(root, 'workspace');
await mkdir(workspace);
const prompt = 'Review this message.';
const rewritten = 'Cordis accepted this message.';
const tool = { name: 'review_echo', id: 'probe_call', args: {}, text: rewritten };
const countTool = { name: 'count_chars', id: 'native_call', args: { text: '中文😀' }, text: '3' };
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const exec = promisify(execFile);
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);

function processCount(stderr, label) {
  const prefix = 'DSHR_PROCESS_TREE ';
  const row = stderr.split(/\r?\n/).find(line => line.startsWith(prefix));
  assert.ok(row, `missing job accounting for ${label}\n${stderr}`);
  return JSON.parse(row.slice(prefix.length)).processes;
}

let receiving;
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    let raw = '';
    for await (const part of request.setEncoding('utf8')) raw += part;
    const input = JSON.parse(raw);
    receiving.requests.push(input);
    const reviewAdvertised = input.tools?.some(definition => definition.name === tool.name) ?? false;
    assert.equal(reviewAdvertised, receiving.tool?.name === tool.name);
    const text = receiving.expectedPrompt;
    const wire = messagesAnswer(input, receiving.tool ? [receiving.tool] : 'text', workspace, false, text);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(wire);
  } catch (error) {
    receiving.failures.push(error.message);
    response.writeHead(400, { 'Content-Type': 'application/json' }).end(JSON.stringify({
      type: 'error', error: { type: 'invalid_request_error', message: error.message },
    }));
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
Object.assign(env, { DSH_TELEMETRY_MODE: 'DISABLED', DSHR_FIXTURE_PORT: String(port),
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: `http://127.0.0.1:${port}` });

async function run(label, { official = false, plugin = true, callTool = true, grantTool = callTool,
  task = prompt, expectedCode = 0, initialized = true, rewrite = plugin && (official || initialized),
  modelStream, replacement = false, upstreamLoop = false, defaultLoop = !replacement && !upstreamLoop,
  resume, obsoleteSetting, nativeCount = false, rootPlugin = false,
  expectedPrompt = replacement ? 'Factory drove ' + task : rewrite ? rewritten : prompt } = {}) {
  const home = join(root, label, 'home');
  const dir = join(home, 'profiles', 'headless');
  const data = join(root, label, 'sessions');
  const marker = join(root, label, 'lifecycle.txt');
  const probeEntry = { id:'review-probe', name:'./review-probe.mjs', disabled:!plugin };
  if (initialized) {
    initProfile(dir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
    await writeFile(join(dir, 'cordis.yml'), JSON.stringify(rootPlugin ? [probeEntry] : []));
  } else await mkdir(dir, { recursive: true });
  const credentials = join(home, '.credentials.yaml');
  const profileCredentials = !official && (replacement || upstreamLoop);
  if (profileCredentials) await writeFile(credentials,
    `version: 1\nrefs:\n  DEEPSEEK_API_KEY: ${JSON.stringify(fixtureKey)}\n`, { mode:0o600 });
  await writeFile(join(dir, 'review-probe.mjs'), `
    import assert from 'node:assert/strict';
    import { appendFileSync } from 'node:fs';
    import { defineTool } from ${JSON.stringify(resolveModule('dsh-tools'))};
    export const inject = ['tools', 'sessions', 'llm'];
    export function apply(ctx) {
      const mark = value => appendFileSync(${JSON.stringify(marker)}, value + '\\n');
      const accepted = new WeakMap();
      mark('mounted');
      ctx.effect(() => () => mark('disposed'));
      const modelStream = ${JSON.stringify(modelStream ?? null)};
      if (modelStream) ctx.on('llm/stream', async function* (options, next) {
        assert.ok(ctx.sessions.get(options.sessionId));
        assert.equal(options.provider, 'deepseek-official');
        assert.ok(options.messages.some(message => message.content.some(block => block.text === ${JSON.stringify(rewritten)})));
        mark('model:' + modelStream);
        if (modelStream === 'replace') {
          const block = { type:'text', text:'Model replaced in Cordis.' };
          yield { type:'block-start', index:0, blockType:'text' };
          yield { type:'block-end', index:0, block };
          yield { type:'finish', reason:{kind:'stop'} };
          return;
        }
        for await (const chunk of next()) {
          if (chunk.type === 'text-delta') yield { ...chunk, text:chunk.text.toUpperCase() };
          else if (chunk.type === 'block-end' && chunk.block.type === 'text') {
            mark('text-block-end');
            yield { ...chunk, block:{ ...chunk.block, text:chunk.block.text.toUpperCase() } };
          } else yield chunk;
        }
      }, { global:true });
      ctx.on('agent/pre-step', async ({ agent, messages, step }, next) => {
        assert.equal(ctx.sessions.get(agent.id), agent.session);
        mark('step:' + step);
        if (messages.some(message => message.content.some(block => block.text === 'Reject this step.'))) {
          return { kind: 'reject' };
        }
        const decision = await next();
        if (decision.kind !== 'enter' || messages.length === 0) return decision;
        const input = messages.find(message => message.content.some(block => block.text === ${JSON.stringify(prompt)}));
        if (!input) return decision;
        const text = ${JSON.stringify(rewritten)};
        accepted.set(agent.session, text);
        return { ...decision, messages: decision.messages.map(message => message.id === input.id ?
          { ...message, content: [{ type: 'text', text }] } : message) };
      }, { global: true });
      ctx.tools.register(defineTool({ name: 'review_echo', description: 'Read the accepted review text.', parameters: {},
        output: { schema: { type: 'object', additionalProperties: false, properties: { text: { type: 'string', required: true } } },
          render: (_args, result) => [{ type: 'text', text: result.text }] },
        async execute(_args, { agent }) {
          assert.equal(ctx.sessions.get(agent.id), agent.session);
          const text = accepted.get(agent.session);
          assert.equal(text, ${JSON.stringify(rewritten)});
          mark('executed');
          return { text };
        },
      }));
    }
  `);
  if (replacement) await writeFile(join(dir, 'replacement.mjs'), `
    import AgentLoop from ${JSON.stringify(resolveModule('dsh-agent-loop'))};
    function wrap(handle) {
      const followup = handle.agent.followup.bind(handle.agent);
      handle.agent.followup = input => followup({ ...input,
        content:input.content.map(block => block.type === 'text' ?
          { ...block, text:'Factory drove ' + block.text } : block) });
      return handle;
    }
    export default class Replacement extends AgentLoop {
      async createAgent(...args) { return wrap(await super.createAgent(...args)); }
      async resume(...args) { return wrap(await super.resume(...args)); }
    }
  `);
  const patches = [
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    { id: 'llm-deepseek', config: { reasoningEffort: 'off', baseURL:`http://127.0.0.1:${port}` } },
    ...(profileCredentials ? [{ id:'credentials', disabled:false, config:{ path:credentials, watch:false } }] : []),
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'none' } },
    ...(!rootPlugin && plugin !== null ? [{ insert:[probeEntry] }] : []),
    ...(defaultLoop ? [] : [{ id: 'agent-loop', disabled: true }]),
    ...(upstreamLoop ? [{ insert:[{ id:'upstream-loop', name:'@deepseek-ai/dsh-agent-loop' }] }] : []),
    ...(replacement ? [{ insert:[{ id:'custom-driver', name:'./replacement.mjs' }] }] : []),
  ];
  await writeFile(join(dir, 'cordis.patch.yml'), JSON.stringify(patches));
  const profile = join(root, label, 'profile.json');
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, ...obsoleteSetting } }));
  const args = official ? ['--import', guard, stock, '--profile', 'headless'] : [
    'headless', '--profile', profile, ...(grantTool ? ['--allow-tool', tool.name] : []),
    ...(nativeCount ? ['--allow-tool', countTool.name] : []),
  ];
  receiving = { expectedPrompt, tool:nativeCount ? countTool : callTool ? tool : undefined, requests: [], failures: [] };
  const measured = !official && meter;
  const result = await exec(official ? process.execPath : measured || cli, [
    ...(measured ? [cli] : []),
    ...args, ...(resume ? ['--session-id', resume] : []), '--json', '--', task,
  ], {
    cwd: workspace, env: { ...env, DSH_HOME: home, DSH_AGENTS_HOME: join(root, label, 'agents') },
    timeout: 55_000, maxBuffer: 4 * 1024 * 1024,
  }).catch(error => error);
  assert.deepEqual(receiving.failures, [], label);
  assert.equal(result.code ?? 0, expectedCode, `${label}\n${result.stdout}\n${result.stderr}`);
  const processes = measured ? processCount(result.stderr, label) : undefined;
  const rows = result.stdout.trim().split('\n').filter(Boolean).map(line => JSON.parse(line));
  const session = rows.find(row => row.type === 'session')?.sessionId;
  let history = [];
  if (session && rows.some(row => row.type === 'status')) {
    const read = await exec(cli, ['history', '--data-dir', data, '--session', session], { cwd: workspace, env });
    history = JSON.parse(read.stdout).events;
  }
  return { rows, history, session, processes, requests: receiving.requests,
    marks: (await readFile(marker, 'utf8').catch(error => {
      if (error.code === 'ENOENT') return '';
      throw error;
    })).trim().split('\n').filter(Boolean) };
}

const userTexts = run => run.history.filter(event => event.type === 'user/message' && event.data.source.kind === 'user')
  .flatMap(event => event.data.content.map(block => block.text));
const probeResult = run => run.rows.find(row => row.type === 'tool_result');
const final = run => run.rows.find(row => row.type === 'final');

async function driverCases(processBaseline) {
  const base = { plugin:false, callTool:false };
  const stockDriver = await run('cordis-stock', { ...base, upstreamLoop:true });
  assert.equal(final(stockDriver).reason.kind, 'completed');
  assert.deepEqual(userTexts(stockDriver), [prompt]);
  assert.equal(stockDriver.requests.length, 1);
  const driverTool = await run('cordis-tool', { upstreamLoop:true });
  assert.equal(probeResult(driverTool).status, 'completed');
  assert.equal(probeResult(driverTool).result, rewritten);
  assert.equal(driverTool.requests.length, 2);

  const replacement = { ...base, replacement:true };
  const official = await run('official-replacement', { ...replacement, official:true });
  const chosen = await run('cordis-replacement', replacement);
  for (const outcome of [chosen, official]) {
    assert.equal(final(outcome).reason.kind, 'completed');
    assert.deepEqual(userTexts(outcome), ['Factory drove ' + prompt]);
    assert.equal(outcome.requests.length, 1);
  }
  const task = 'Resume with the replacement factory.';
  const resumed = await run('cordis-replacement', { ...replacement, task, resume:chosen.session });
  assert.equal(resumed.session, chosen.session);
  assert.equal(final(resumed).reason.kind, 'completed');
  assert.deepEqual(userTexts(resumed), ['Factory drove ' + prompt, 'Factory drove ' + task]);
  assert.ok(resumed.history.every((event, index) => event.seq === index));
  assert.deepEqual(resumed.history.slice(0, chosen.history.length), chosen.history);

  const missing = await run('cordis-missing', { ...base, defaultLoop:false, expectedCode:1 });
  assert.match(missing.rows.find(row => row.type === 'error').message, /no agent factory registered/);
  assert.equal(missing.requests.length, 0);
  if (meter) assert.equal(missing.processes, processBaseline);
  const obsoleteFieldsRejected = [];
  for (const [field, value] of [['driver', 'cordis'], ['host', 'shared']]) {
    const obsolete = await run('obsolete-' + field + '-key',
      { ...base, obsoleteSetting:{ [field]:value }, expectedCode:1 });
    assert.ok(obsolete.rows.find(row => row.type === 'error').message.includes('unknown field `' + field + '`'));
    assert.equal(obsolete.requests.length, 0);
    obsoleteFieldsRejected.push(field);
  }
  return { selection:'profile-assembly', obsoleteFieldsRejected,
    stockRequests:stockDriver.requests.length, toolResult:probeResult(driverTool).result,
    replacementInput:userTexts(chosen),
    officialReplacementInput:userTexts(official), resumedInputs:userTexts(resumed), missingFactoryRequests:0 };
}

try {
  const pathNodeVersion = meter ? (await exec('node', ['--version'], { cwd:workspace, env, timeout:10_000 })).stdout.trim() : undefined;
  // The job counter can include a Windows console helper. Measure the same
  // executable and wrapper without a turn, then compare the process totals.
  const processBaseline = meter ? processCount(
    (await exec(meter, [cli, '--version'], { cwd:workspace, env, timeout:10_000 })).stderr, 'version control',
  ) : undefined;
  const native = await run('native-initialized', { plugin:null, callTool:false, nativeCount:true });
  assert.equal(final(native).reason.kind, 'completed');
  assert.equal(probeResult(native).result, countTool.text);
  assert.equal(native.requests.length, 2);
  assert.deepEqual(native.marks, []);
  if (meter) assert.equal(native.processes, processBaseline);

  const drivers = await driverCases(processBaseline);
  const official = await run('official', { official: true });
  const candidate = await run('shared');
  for (const outcome of [official, candidate]) {
    assert.equal(outcome.requests.length, 2);
    assert.equal(probeResult(outcome).status, 'completed');
    assert.equal(probeResult(outcome).result, rewritten);
    assert.equal(final(outcome).text, chunks.join(''));
    assert.deepEqual(userTexts(outcome), [rewritten]);
    assert.deepEqual(outcome.marks, ['mounted', 'step:1', 'executed', 'step:2', 'disposed']);
  }
  const schema = request => request.tools.find(entry => entry.name === tool.name);
  assert.deepEqual(schema(candidate.requests[0]), schema(official.requests[0]));
  if (meter) assert.equal(candidate.processes, processBaseline + 1);

  const denied = await run('no-grant', { callTool:false, rootPlugin:true });
  assert.equal(denied.requests.length, 1);
  assert.deepEqual(userTexts(denied), [rewritten]);
  assert.equal(probeResult(denied), undefined);
  if (meter) assert.equal(denied.processes, processBaseline + 1);
  const disabled = await run('disabled', { plugin: false, callTool: false });
  assert.deepEqual(disabled.marks, []);
  assert.deepEqual(userTexts(disabled), [prompt]);
  if (meter) assert.equal(disabled.processes, processBaseline);
  const disabledGrant = await run('disabled-grant', { plugin: false, callTool: false, grantTool: true, expectedCode: 1 });
  assert.match(disabledGrant.rows[0].message, /unknown allowed tool review_echo/);
  assert.deepEqual(disabledGrant.requests, []);

  for (const [label, isOfficial] of [['official-reject', true], ['shared-reject', false]]) {
    const rejected = await run(label, { official: isOfficial, callTool: false, task: 'Reject this step.', expectedCode: 1 });
    assert.deepEqual(userTexts(rejected), []);
    assert.deepEqual(rejected.requests, []);
    assert.equal(final(rejected).reason.kind, 'blocked');
    assert.ok(!rejected.history.some(event => event.type === 'step/start'));
  }
  const legacy = await run('native-default', { callTool: false, initialized: false });
  assert.deepEqual(userTexts(legacy), [prompt]);
  assert.deepEqual(legacy.marks, []);

  const modelCases = [];
  const assistantTexts = outcome => outcome.history.filter(event => event.type === 'assistant/message')
    .flatMap(event => event.data.message.content.filter(block => block.type === 'text').map(block => block.text));
  for (const modelStream of ['wrap', 'replace']) {
    for (const official of [true, false]) {
      const callTool = modelStream === 'wrap';
      const name = official ? 'official' : 'shared';
      const outcome = await run(name + '-' + modelStream, { official, callTool, modelStream });
      const expectedText = callTool ? chunks.join('').toUpperCase() : 'Model replaced in Cordis.';
      assert.equal(outcome.requests.length, callTool ? 2 : 0);
      assert.equal(final(outcome).text, expectedText);
      assert.deepEqual(assistantTexts(outcome), [expectedText]);
      assert.deepEqual(outcome.marks.filter(mark => mark.startsWith('model:')),
        Array(callTool ? 2 : 1).fill('model:' + modelStream));
      if (callTool) assert.equal(outcome.marks.filter(mark => mark === 'text-block-end').length, 1);
      assert.equal(probeResult(outcome)?.result, callTool ? rewritten : undefined);
      modelCases.push({ runner:name, mode:modelStream, providerRequests:outcome.requests.length,
        text:expectedText, ...(callTool && {toolResult:probeResult(outcome).result}) });
    }
  }

  const evidence = { upstreamVersion: '0.2.2-rc.5', upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', cordis: '4.1.0',
    platform: process.platform, arch: process.arch, node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    requestsPerPositiveRun: 2, modelToolSchema: schema(candidate.requests[0]),
    committedUserInput: userTexts(candidate), toolResult: probeResult(candidate).result,
    lifecycle: candidate.marks, modelCases, drivers, verified: ['same plugin on official and shared Rust Headless',
      'same Session in hook and tool', 'model schema parity', 'explicit authorization',
      'disabled plugin and driver', 'rejection before opening a step', 'native default'] };
  if (meter) evidence.processCounts = { pathNodeVersion, processBaseline,
    native:native.processes, nativeNodeProcesses:native.processes - processBaseline, nativeToolResult:probeResult(native).result,
    disabledPlugin:disabled.processes, plugin:candidate.processes, pluginNodeProcesses:candidate.processes - processBaseline,
    hookOnly:denied.processes };
  const result = JSON.stringify(evidence, null, 2) + '\n';
  if (report) await writeFile(resolve(report), result);
  process.stdout.write(result);
} finally {
  server.close();
}
