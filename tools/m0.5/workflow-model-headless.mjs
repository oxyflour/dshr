import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, report, candidate] = process.argv.slice(2);
assert.ok(installation && report);
const install = resolve(installation);
const cli = candidate && resolve(candidate);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const pkg of ['dsh', 'dsh-subagent', 'dsh-workflow-ptc', 'dsh-tool-workflow', 'dsh-llm-deepseek-api-key']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const official = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const meter = process.env.DSHR_PROCESS_TREE_EXE;
const trials = Number(process.env.DSHR_TEST_WORKFLOW_MODEL_TRIALS ?? 0);
assert.ok(Number.isSafeInteger(trials) && trials >= 0 && (!trials || cli && meter));
const scratch = await privateShellRoot(join(tmpdir(), 'dshr-workflow-model-'));
const names = ['inherit', 'same', 'other'];
const prompts = Object.fromEntries(names.map(name => [name, `Return the isolated ${name} model response.`]));
const initial = 'Run the isolated model-routing workflow.';
const flash = 'deepseek-flash';
const alternate = 'fixture-analysis-model';
const provider = 'deepseek-official';
const id = 'fixture_workflow_model';
const output = 'fixture_model_output';
const jobTools = ['job_list', 'job_output', 'job_kill'];
const content = chunks.join('');
let active;
const call = (name, id, args) => ({ name, id, args });
const wire = input => ({ model: input.model, thinking: input.thinking, outputConfig: input.output_config ?? null,
  maxTokens: input.max_tokens });
function result(blocks, id) {
  const row = blocks.find(block => block.type === 'tool_result' && block.tool_use_id === id);
  assert.ok(row, `visible result missing for ${id}`);
  return { failed: row.is_error === true,
    text: typeof row.content === 'string' ? row.content : row.content.map(block => block.text).join('') };
}

function launch(mode) {
  const child = (label, selection) => `agent(${JSON.stringify(prompts[label])}${selection ? ', ' + JSON.stringify(selection) : ''})`;
  const picked = child('other', { model: alternate });
  const script = mode === 'invalid-provider' ? `return await ${child('other', { provider: 'fixture-unregistered-provider' })};`
    : mode === 'kill' ? `return await ${picked};`
    : `return { inherited: await ${child('inherit')}, same: await ${child('same', { provider, model: flash })}, other: await ${picked} };`;
  return call('workflow', id, { meta: { name: 'model-fixture', description: 'Route isolated, deterministic child tasks.' }, script,
    ...(mode === 'background' || mode === 'kill' ? { run_in_background: true } : {}) });
}

async function rootReply(run, input, blocks) {
  const step = run.root++;
  run.rootRequests.push(wire(input));
  if (step === 0) {
    run.schema = input.tools.find(tool => tool.name === 'workflow');
    assert.ok(run.schema);
    assert.equal(run.schema.input_schema.properties.run_in_background?.type, run.background ? 'boolean' : undefined);
    return launch(run.mode);
  }
  if (!run.background) {
    run.result = result(blocks, id);
    if (run.mode === 'foreground') assert.equal(run.result.text.split(content).length - 1, 3);
    return 'text';
  }
  if (step === 1) {
    const started = result(blocks, id);
    assert.equal(started.failed, false);
    run.job = started.text.match(/workflow-[a-f0-9]{16}/)?.[0];
    assert.ok(run.job, started.text);
    await Promise.race([run.started.promise, delay(5_000, undefined, { ref: false }).then(() => {
      throw Error('child model request did not start during parent model generation');
    })]);
    if (run.mode === 'kill') return call('job_kill', 'fixture_model_kill', { job_id: run.job });
    return call('job_output', output, { job_id: run.job, wait: true, timeout_ms: 11_000 });
  }
  if (run.mode === 'kill' && step === 2) return call('job_output', output, { job_id: run.job, wait: true, timeout_ms: 11_000 });
  run.result = result(blocks, output);
  assert.equal(run.result.failed, false);
  run.result.text = run.result.text.replaceAll(run.job, '<job>');
  if (run.mode === 'background') assert.equal(run.result.text.split(content).length - 1, 3);
  else assert.match(run.result.text, /killed/);
  return 'text';
}

const server = createServer(async (request, response) => {
  const run = active;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const bytes = [];
    for await (const part of request) bytes.push(part);
    const input = JSON.parse(Buffer.concat(bytes));
    const blocks = input.messages.flatMap(message => message.content);
    const name = names.find(name => blocks.some(block => block.type === 'text' && block.text === prompts[name]));
    let next;
    if (name) {
      assert.equal(run.children[name], undefined, 'unexpected repeated child model request');
      run.children[name] = wire(input);
      run.started.resolve();
      if (run.mode === 'kill') {
        await once(response, 'close');
        run.childCancelled = true;
        return;
      }
      next = 'text';
    } else {
      assert.ok(blocks.some(block => block.type === 'text' && block.text === initial));
      next = await rootReply(run, input, blocks);
    }
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(filtered,
      next === 'text' ? next : [next], undefined, false, name ? prompts[name] : initial));
  } catch (error) {
    run.error ??= error;
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;
const inherited = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata'].includes(name.toLowerCase())));

async function history(data, id) {
  return withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return { header: handle.header, events: (await handle.read()).events }; }
    finally { await handle.close(); }
  });
}

async function verify(mode, engine, measured = false) {
  const stock = engine === 'official';
  const background = ['background', 'kill'].includes(mode);
  const root = await mkdtemp(join(scratch, `${engine}-${mode}-`));
  const cwd = join(root, 'workspace'), data = join(root, 'sessions'), home = join(root, 'home');
  const patch = join(root, 'patch.yml'), profile = join(root, 'profile.json');
  await mkdir(cwd);
  await writeFile(patch, JSON.stringify([
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'agent-default-model', config: { provider, model: flash, reasoningEffort: 'off' } },
    { id: 'llm-deepseek', config: { baseURL: 'http://127.0.0.1:' + port, reasoningEffort: 'high', models: [
      { id: flash, contextWindow: 20_000, maxTokens: 401 },
      { id: alternate, contextWindow: 30_000, maxTokens: 701 },
    ] } },
    { id: 'tool-workflow', config: { enableRunInBackground: background } },
    ...['session-title-llm', 'agent-instructions', 'llm-retry'].map(id => ({ id, disabled: true })),
    { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  if (!stock) await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const grants = ['workflow', ...(background ? jobTools : [])];
  const entry = stock ? ['--import', guard, official, '--profile', 'headless', '--patch', patch]
    : ['headless', '--profile', profile, ...grants.flatMap(name => ['--allow-tool', name])];
  const args = [...entry, '--permission-mode', 'read-only', '--approval-policy', 'never', '--json', '--', initial];
  const exe = stock ? process.execPath : cli;
  const env = { ...inherited, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_DISABLED: '1',
    DSHR_FIXTURE_PORT: String(port), DEEPSEEK_API_KEY: fixtureKey };
  const run = active = { mode, background, children: {}, root: 0, rootRequests: [], started: Promise.withResolvers() };
  const start = performance.now();
  const output = await exec(measured ? meter : exe, measured ? [exe, ...args] : args,
    { cwd, env, timeout: 40_000, maxBuffer: 4 * 1024 * 1024 }).catch(error => { throw run.error ?? error; });
  const elapsedMs = performance.now() - start;
  if (run.error) throw run.error;
  assert.equal(run.root, mode === 'kill' ? 4 : background ? 3 : 2);
  const final = output.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
  assert.equal(final.reason.kind, 'completed');
  assert.ok(run.rootRequests.every(request => request.model === flash && request.maxTokens === 401 && request.thinking.type === 'disabled'));
  const expectedNames = mode === 'invalid-provider' ? [] : mode === 'kill' ? ['other'] : names;
  assert.deepEqual(Object.keys(run.children), expectedNames);
  for (const name of expectedNames) {
    const request = run.children[name];
    assert.equal(request.model, name === 'other' ? alternate : flash);
    assert.equal(request.maxTokens, name === 'other' ? 701 : 401);
    assert.equal(request.thinking.type, name === 'other' ? 'enabled' : 'disabled');
  }
  const { events } = await history(data, final.sessionId);
  const starts = events.filter(event => event.type === 'tool-workflow/agent-start');
  const routes = [];
  for (const { data: { childId } } of starts) {
    const child = await history(data, childId);
    assert.equal(child.header.parentSession, final.sessionId);
    const request = child.events.find(event => event.type === 'request/header')?.data.header;
    if (!request && mode !== 'invalid-provider') assert.fail('child request header missing');
    if (request) routes.push({ model: request.config.model, provider: request.config.provider,
      effort: request.config.reasoningEffort, defaultEffort: request.adapterDefaults?.reasoningEffort === true,
      contextWindow: child.events.find(event => event.type === 'request/context')?.data.contextWindow });
  }
  if (mode !== 'invalid-provider') {
    assert.deepEqual(routes.map(route => route.model), expectedNames.map(name => name === 'other' ? alternate : flash));
    assert.deepEqual(routes.map(route => route.contextWindow), expectedNames.map(name => name === 'other' ? 30_000 : 20_000));
  }
  if (mode === 'kill') assert.equal(run.childCancelled, true);
  if (mode === 'invalid-provider') {
    assert.equal(starts.length, 1);
    assert.equal(events.find(event => event.type === 'tool-workflow/agent-end')?.data.outcome, 'failed');
    assert.equal(run.result.failed, false);
    assert.match(run.result.text, /Return value:\nnull$/);
  }
  const memory = measured && output.stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (measured) assert.ok(memory, output.stderr);
  return { mode, elapsedMs, children: run.children, root: run.rootRequests[0], routes,
    childCancelled: Boolean(run.childCancelled), result: run.result, schema: run.schema,
    ...(memory && { processTree: JSON.parse(memory.slice('DSHR_PROCESS_TREE '.length)) }) };
}

try {
  const observed = [], rust = [], samples = [];
  const modes = process.env.DSHR_TEST_WORKFLOW_MODEL_CASES?.split(',') ?? ['foreground', 'background', 'kill', 'invalid-provider'];
  const compare = (left, right) => {
    assert.deepEqual(left.schema, right.schema);
    assert.deepEqual(left.children, right.children);
    assert.deepEqual(left.root, right.root);
    if (left.mode !== 'invalid-provider') assert.deepEqual(left.routes, right.routes);
    assert.deepEqual(left.result, right.result);
  };
  for (const mode of modes) {
    assert.ok(['foreground', 'background', 'kill', 'invalid-provider'].includes(mode));
    const stock = await verify(mode, 'official');
    observed.push(stock);
    if (cli) {
      const current = await verify(mode, 'rust');
      compare(stock, current);
      rust.push(current);
    }
  }
  for (let index = -2; trials && index < trials; index++) {
    const pair = {};
    for (const engine of index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official']) pair[engine] = await verify('foreground', engine, true);
    compare(pair.official, pair.rust);
    if (index >= 0) samples.push(Object.fromEntries(Object.entries(pair).map(([engine, { elapsedMs, processTree }]) =>
      [engine, { elapsedMs, processTree }])));
  }
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', loopbackOnly: true, observed,
    ...(cli && { rust, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex') }),
    ...(trials && { trials, warmups: 2, samples }),
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
