import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { chunks, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report, mode = '0'] = process.argv.slice(2);
assert.ok(report, 'pass the DSH installation, CLI and report path');
const candidateOnly = mode === 'candidate-only';
const trials = candidateOnly ? 0 : Number(mode);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const initialized = process.env.DSHR_BENCH_INITIALIZED_PROFILE === '1';
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-llm', 'dsh-llm-deepseek', 'dsh-deepseek-account', 'dsh-llm-deepseek-account',
  'dsh-authorization', 'dsh-credentials-local']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const boot = initialized ? await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot'))) : undefined;
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(base, { recursive: true });
const root = await mkdtemp(join(base, 'dshr-account-round-'));
const workspace = join(root, 'workspace');
await mkdir(workspace);
const provider = 'deepseek-account';
const model = 'deepseek-flash';
const token = 'synthetic-account-cli-token';
const retained = 'synthetic-unrelated-ref';
const decoy = 'synthetic-decoy-api-key';
const initial = 'Inspect the directory in this synthetic account turn.';
const followup = 'Resume this synthetic account turn.';
let active;

const server = createServer(async (request, response) => {
  const current = active;
  try {
    assert.equal(request.headers['x-dsh-auth-token'] === token, true, 'expected the synthetic account header');
    assert.equal(request.headers['x-api-key'], undefined);
    assert.equal(request.headers.authorization, undefined);
    if (request.url === '/models') {
      current.catalog++;
      assert.equal(request.method, 'GET');
      return response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ data: [{
        id: model, input_modalities: ['text'], api_capabilities: { anthropic_messages: {} },
      }] }));
    }
    assert.equal(request.method, 'POST');
    assert.equal(request.url, '/account/v1/messages');
    current.firstModelAt ??= performance.now();
    const parts = [];
    for await (const part of request) parts.push(part);
    const input = JSON.parse(Buffer.concat(parts));
    current.messages++;
    current.maxTokens.push(input.max_tokens);
    assert.equal(input.model, model);
    assert.ok(JSON.stringify(input.messages).includes(current.task));
    if (current.failure === 'rejected') {
      return response.writeHead(401, { 'Content-Type': 'application/json' }).end(JSON.stringify({
        error: { type: 'authentication_error', message: `Fixture rejected ${token}` },
      }));
    }
    const sse = messagesAnswer(input, 'directory', workspace, false, current.task);
    if (current.failure === 'cancelled' && current.messages === 2) {
      response.on('close', () => { current.closed = true; });
      return response.writeHead(200, { 'Content-Type': 'text/event-stream' })
        .write(sse.split('event: content_block_stop')[0]);
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(sse);
  } catch (error) {
    current.errors.push(error.message);
    if (!response.headersSent) response.writeHead(500);
    response.end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;
const origin = `http://127.0.0.1:${port}`;
const loopback = new URL('./loopback-only.mjs', import.meta.url).href;
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_TELEMETRY_MODE: 'DISABLED', DSHR_FIXTURE_PORT: String(port), DSHR_BENCH_IPC: '1',
  DEEPSEEK_API_KEY: decoy });

async function run(label, { official = false, regular = false, prior, failure, credentials, measure = false } = {}) {
  const home = prior?.home ?? join(root, label, 'home');
  const data = prior?.data ?? join(root, label, 'sessions');
  await mkdir(home, { recursive: true });
  if (boot && !prior) {
    boot.initProfile(join(home, 'profiles', 'headless'), ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  }
  const managed = credentials ?? join(home, '.credentials.yaml');
  if (!credentials && !prior) {
    await writeFile(managed, JSON.stringify({ version: 1, refs: { UNRELATED: retained }, records: {
      'deepseek-account-platform/default': { kind: 'grant', payload: { version: 1, issuer: origin, token } },
    } }), { mode: 0o600 });
  }
  const patch = join(root, label + '.patch.yml');
  const config = join(root, label + '.json');
  await writeFile(patch, JSON.stringify([
    { id: 'authorization', disabled: false },
    { id: 'credentials', disabled: false, config: { path: managed, watch: false } },
    { id: 'deepseek-account', disabled: false, config: { platformOrigin: origin, harnessOrigin: origin,
      inferenceOrigin: failure === 'foreign-origin' ? 'http://127.0.0.1:1' : origin, allowLoopbackHttp: true } },
    { id: 'llm-deepseek-account', config: { baseURL: `${origin}/account`, thinking: 'disabled',
      modelOverrides: { [model]: { maxTokens: 128 } } } },
    { id: 'agent-default-model', config: { provider, model } },
    { id: 'llm-deepseek', disabled: true }, { id: 'session-title-llm', disabled: true },
    { id: 'session-log-deepseek', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  ]));
  await writeFile(config, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const task = prior ? followup : initial;
  active = { task, failure, catalog: 0, messages: 0, maxTokens: [], closed: false, errors: [] };
  const args = official ? ['--import', loopback, stock, '--profile', 'headless', '--patch', patch]
    : [regular ? 'run' : 'headless', '--profile', config, '--allow-tool', 'working_directory'];
  if (regular) args.push('--session', label);
  if (prior) args.push('--session-id', prior.id);
  if (failure === 'cancelled') args.push('--cancel-after-ms', '950');
  args.push('--json', '--', task);
  let stdout = '', stderr = '';
  const started = performance.now();
  const program = official ? process.execPath : cli;
  const wrapper = measure && meter;
  const child = spawn(wrapper || program, wrapper ? [program, ...args] : args, { cwd: workspace,
    env: { ...env, DSH_HOME: home, DSH_AGENTS_HOME: join(home, 'agents') }, timeout: 45_000,
    stdio: ['ignore', 'pipe', 'pipe'] });
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [exit] = await once(child, 'close');
  const ms = performance.now() - started;
  assert.ok(![token, decoy].some(secret => stdout.includes(secret) || stderr.includes(secret)), 'credentials leaked to CLI output');
  assert.deepEqual(active.errors, [], `${label} in ${root}`);
  assert.equal(exit, failure ? 1 : 0, `${label} in ${root}\n${stderr}\n${stdout}`);
  const rows = stdout.trim().split('\n').map(line => JSON.parse(line));
  if (!regular) assert.equal(rows[0].type, 'session');
  const id = regular ? label : rows[0].sessionId;
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  if (!official) assert.equal(workers, 1);
  let tree;
  if (wrapper) {
    const prefix = 'DSHR_PROCESS_TREE ';
    const line = stderr.split(/\r?\n/).find(line => line.startsWith(prefix));
    assert.ok(line);
    tree = JSON.parse(line.slice(prefix.length));
    assert.ok(tree.peakCommitBytes > 0);
  }
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  assert.ok(!JSON.stringify(events).includes(token), 'stored account credentials leaked to the session');
  return { id, data, home, managed, events, ms, workers, ...active, tree, firstModelMs: active.firstModelAt - started };
}

function verify(result, requests) {
  assert.equal(result.catalog, 1);
  assert.equal(result.messages, requests);
  assert.ok(result.maxTokens.every(value => value === 128));
  const output = result.events.findLast(event => event.type === 'assistant/message').data;
  assert.equal(output.message.content.map(block => block.text).join(''), chunks.join(''));
  assert.equal(output.usage.totalTokens, 10);
  const header = result.events.findLast(event => event.type === 'request/header').data.header.config;
  assert.equal(header.provider, provider);
  assert.equal(header.model, model);
  assert.equal(header.maxTokens, 128);
  assert.equal(result.events.at(-1).data.reason.kind, 'completed');
}

function failureOf(result) {
  const reason = result.events.at(-1).data.reason;
  assert.equal(reason.kind, 'error');
  return reason.error;
}

try {
  const candidate = await run('candidate');
  verify(candidate, 2);
  const regular = await run('regular', { regular: true });
  verify(regular, 2);
  const rejection = await run('rejected', { failure: 'rejected' });
  assert.equal(rejection.messages, 1);
  assert.equal(failureOf(rejection).code, 'ACCOUNT_TOKEN_INVALID');
  assert.equal(failureOf(rejection).status, 401);
  const store = await readFile(rejection.managed, 'utf8');
  assert.ok(!store.includes(token) && store.includes(retained));
  const unsigned = await run('signed-out', { failure: 'signed-out', credentials: rejection.managed });
  assert.deepEqual([unsigned.catalog, unsigned.messages], [0, 0]);
  assert.equal(failureOf(unsigned).code, 'ACCOUNT_SIGN_IN_REQUIRED');
  const foreign = await run('foreign', { failure: 'foreign-origin' });
  assert.deepEqual([foreign.catalog, foreign.messages], [0, 0]);
  assert.equal(failureOf(foreign).code, 'ACCOUNT_SIGN_IN_REQUIRED');
  const cancelled = await run('cancelled', { failure: 'cancelled' });
  assert.equal(cancelled.messages, 2);
  assert.equal(cancelled.events.at(-1).data.reason.kind, 'aborted');
  assert.equal(cancelled.closed, true);

  const samples = [];
  const warmups = trials ? 2 : 0;
  if (!candidateOnly) {
    const official = await run('official', { official: true });
    verify(official, 2);
    const rustToOriginal = await run('rust-to-original', { official: true, prior: candidate });
    const originalToRust = await run('original-to-rust', { prior: official });
    verify(rustToOriginal, 1);
    verify(originalToRust, 1);
    assert.deepEqual(rustToOriginal.events.slice(0, candidate.events.length), candidate.events);
    assert.deepEqual(originalToRust.events.slice(0, official.events.length), official.events);
    for (let index = 0; index < warmups + trials; index++) {
      const sample = {};
      for (const official of index % 2 ? [true, false] : [false, true]) {
        const name = official ? 'official' : 'candidate';
        const result = await run(`${name}-sample-${index}`, { official, measure: true });
        verify(result, 2);
        sample[name] = { ms: result.ms, firstModelMs: result.firstModelMs, tree: result.tree };
      }
      if (index >= warmups) samples.push(sample);
    }
  }
  const evidence = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    syntheticAccountAndLoopbackOnly: true, runAndHeadlessToolRoundTrip: true,
    catalogAndMessagesUseAccountAuthentication: true, rejectsOtherInferenceOrigins: true,
    rejectedTokenRemovedButUnrelatedRefRetained: true, signedOutSendsNoRequest: true,
    cancelledStreamClosed: true, workers: candidate.workers, originalV4Readback: true,
    originalToRust: !candidateOnly, rustToOriginal: !candidateOnly, initializedProfileBeforeTiming: initialized,
    warmups, samples };
  await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
