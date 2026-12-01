import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, sampleCount = '0'] = process.argv.slice(2);
assert.ok(report, 'pass the locked DSH installation, candidate CLI and output report');
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const module of ['dsh', 'dsh-llm', 'dsh-llm-pi-ai']) {
  assert.equal(require(`@deepseek-ai/${module}/package.json`).version, version);
}
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(parent, { recursive: true });
const root = await mkdtemp(join(parent, 'dshr-pi-ai-'));
const workspace = join(root, 'workspace');
const home = join(root, 'home');
await mkdir(workspace);
const provider = 'fixture-pi';
const model = 'fixture-model';
const key = 'synthetic-pi-ai-verification-key';
const keyEnv = 'DSHR_PI_FIXTURE_KEY';
const tool = 'working_directory';
const callId = 'call_workspace';
const firstTask = 'Find the synthetic workspace using the working directory tool.';
const followTask = 'Resume the synthetic directory check.';
const cancelTask = 'Wait for the cancelled stream fixture.';
let active;

const baseChunk = { id: 'synthetic-response', object: 'chat.completion.chunk', created: 0, model };
const sse = value => 'data: ' + JSON.stringify(value) + '\n\n';
const chunk = (delta, finish_reason = null) => sse({ ...baseChunk, choices: [{ index: 0, delta, finish_reason }] });
const usage = sse({ ...baseChunk, choices: [], usage: { prompt_tokens: 8, completion_tokens: 4, total_tokens: 12 } });
const server = createServer(async (request, response) => {
  try {
    const current = active;
    assert.equal(request.url, '/v1/chat/completions');
    assert.equal(request.headers.authorization, `Bearer ${key}`);
    const parts = [];
    for await (const item of request) parts.push(item);
    const body = JSON.parse(Buffer.concat(parts));
    current.requests.push(body);
    assert.equal(body.model, model);
    assert.equal(body.max_tokens ?? body.max_completion_tokens, 64, Object.keys(body).join(', '));
    assert.equal(body.stream, true);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    if (current.task === cancelTask) {
      response.on('close', () => { current.streamClosed = true; });
      response.write(chunk({ role: 'assistant', content: 'partial fixture reply' }));
      return;
    }
    const result = body.messages.find(message => message.role === 'tool');
    if (current.task === firstTask && !result) {
      assert.ok(body.tools?.some(item => item.function.name === tool));
      return response.end(chunk({ role: 'assistant', tool_calls: [{
        index: 0, id: callId, type: 'function', function: { name: tool, arguments: '{}' },
      }] }) + chunk({}, 'tool_calls') + usage + 'data: [DONE]\n\n');
    }
    assert.equal(result.tool_call_id, callId);
    assert.ok(JSON.stringify(result.content).includes(JSON.stringify(workspace).slice(1, -1)));
    if (current.task === followTask) {
      assert.ok(body.messages.some(message => message.role === 'user' && message.content === followTask));
    }
    const answer = current.task === firstTask ? 'Pi tool complete.' : 'Pi resume complete.';
    response.end(chunk({ role: 'assistant', content: answer.slice(0, 3) }) + chunk({ content: answer.slice(3) })
      + chunk({}, 'stop') + usage + 'data: [DONE]\n\n');
  } catch (error) {
    active.errors.push(error.message);
    if (!response.headersSent) response.writeHead(500);
    response.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const address = server.address();
const endpoint = `http://127.0.0.1:${address.port}/v1`;
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DSHR_FIXTURE_PORT: String(address.port), DSHR_BENCH_IPC: '1' });
const stockCli = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const loopback = new URL('./loopback-only.mjs', import.meta.url).href;

async function run(label, { official = false, task = firstTask, id, data = join(root, label), keyless = false,
  credentialsPath, runCommand = false } = {}) {
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  await writeFile(patch, JSON.stringify([
    { id: 'llm-deepseek', disabled: true }, { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true }, { id: 'session-log-deepseek', disabled: true },
    { id: 'agent-default-model', config: { provider, model } },
    ...(credentialsPath ? [{ id: 'credentials', disabled: false, config: { path: credentialsPath, watch: false } }] : []),
    { id: 'llm-pi-ai', config: { providers: { [provider]: { displayName: 'Fixture Pi',
      baseURL: endpoint, apiKeyEnv: keyEnv, api: 'openai-completions',
      models: [{ id: model, contextWindow: 65536, maxTokens: 64 }],
    } } } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  active = { task, requests: [], errors: [], streamClosed: false };
  const args = official ? ['--import', loopback, stockCli, '--profile', 'headless', '--patch', patch]
    : [runCommand ? 'run' : 'headless', '--profile', profile, '--allow-tool', tool];
  if (runCommand) args.push('--session', label);
  if (id) args.push('--session-id', id);
  if (task === cancelTask) args.push('--cancel-after-ms', '800');
  args.push('--json', '--', task);
  const start = performance.now();
  const child = spawn(official ? process.execPath : cli, args, { cwd: workspace,
    env: keyless ? env : { ...env, [keyEnv]: key }, timeout: 45_000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [exit] = await once(child, 'close');
  const ms = performance.now() - start;
  assert.ok(!stdout.includes(key) && !stderr.includes(key));
  assert.deepEqual(active.errors, [], `${label} in ${root}`);
  assert.equal(exit, task === cancelTask || (keyless && !credentialsPath) ? 1 : 0, `${label} in ${root}\n${stderr}\n${stdout}`);
  const rows = stdout.trim().split('\n').map(line => JSON.parse(line));
  if (!runCommand) assert.equal(rows[0].type, 'session');
  const sessionId = runCommand ? label : rows[0].sessionId;
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  if (!official) assert.equal(workers, 1);
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  return { id: sessionId, data, rows, events, ms, workers, requestCount: active.requests.length,
    streamClosed: active.streamClosed };
}

function verify(result, expected, count) {
  assert.equal(result.rows.at(-1).text, expected);
  assert.equal(result.rows.at(-1).reason.kind, 'completed');
  assert.equal(result.requestCount, count);
  const header = result.events.findLast(event => event.type === 'request/header');
  assert.equal(header.data.header.config.provider, provider);
  assert.equal(header.data.header.config.model, model);
  assert.equal(header.data.header.config.maxTokens, 64);
  assert.equal(result.events.findLast(event => event.type === 'assistant/message').data.usage.totalTokens, 12);
}

try {
  const candidate = await run('candidate');
  verify(candidate, 'Pi tool complete.', 2);
  assert.equal(candidate.rows.find(row => row.type === 'tool_call').tool, tool);
  assert.equal(candidate.rows.find(row => row.type === 'tool_result').status, 'completed');
  const regular = await run('run-entry', { runCommand: true });
  assert.equal(regular.requestCount, 2);
  assert.equal(regular.rows.filter(row => row.type === 'text').map(row => row.text).join(''), 'Pi tool complete.');
  assert.equal(regular.events.find(event => event.type === 'tool/call').data.name, tool);
  assert.equal(regular.events.at(-1).data.reason.kind, 'completed');
  const cancelled = await run('cancelled', { task: cancelTask });
  assert.equal(cancelled.requestCount, 1);
  assert.equal(cancelled.rows.at(-1).reason.kind, 'aborted');
  assert.ok(cancelled.streamClosed);
  const missing = await run('missing-credential', { keyless: true });
  assert.equal(missing.requestCount, 0);
  const credentialsPath = join(root, 'managed-credentials.yaml');
  await writeFile(credentialsPath, JSON.stringify({ version: 1, refs: { [keyEnv]: key } }), { mode: 0o600 });
  const managed = await run('managed-credential', { keyless: true, credentialsPath });
  verify(managed, 'Pi tool complete.', 2);
  const stock = await run('stock', { official: true });
  verify(stock, 'Pi tool complete.', 2);
  const resumedOfficial = await run('resume-stock', { official: true, task: followTask, id: candidate.id, data: candidate.data });
  const resumedRust = await run('resume-rust', { task: followTask, id: stock.id, data: stock.data });
  verify(resumedOfficial, 'Pi resume complete.', 1);
  verify(resumedRust, 'Pi resume complete.', 1);
  assert.deepEqual(resumedOfficial.events.slice(0, candidate.events.length), candidate.events);
  assert.deepEqual(resumedRust.events.slice(0, stock.events.length), stock.events);

  const warmups = trials === 0 ? 0 : 2;
  const samples = [];
  for (let index = 0; index < warmups + trials; index++) {
    const order = index % 2 ? [true, false] : [false, true];
    const sample = {};
    for (const official of order) {
      const name = official ? 'official' : 'candidate';
      const outcome = await run(`${name}-sample-${index}`, { official });
      verify(outcome, 'Pi tool complete.', 2);
      sample[name + 'Ms'] = outcome.ms;
    }
    if (index >= warmups) samples.push(sample);
  }
  const result = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    scope: 'run and Headless with the original pi-ai OpenAI Completions adapter and a fixed loopback provider',
    syntheticCredentialsAndLoopbackOnly: true, requestCredentialSanitized: true,
    workerCount: candidate.workers, toolRoundTripAndUsage: true, originalV4Readback: true,
    cancelledStreamClosed: true, missingCredentialMadeNoRequest: true, managedCredentialWithoutEnvironment: true,
    originalToRust: true, rustToOriginal: true, runEntryToolRoundTrip: true, warmups, samples };
  await writeFile(resolve(report), JSON.stringify(result, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
