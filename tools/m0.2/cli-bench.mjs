import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { cp, mkdir, mkdtemp, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout } from 'node:timers/promises';
import { called, chunks, endpoint, fixtureKey, lastSearchLine, messagesAnswer, mutationFile, mutationFinal, mutationInitial, prompt, reasoningPieces, reasoningSignature, searchFile, searchLine, todoCallId, todoItems, todoResponse, toolScenarios, toolText } from './dsh-messages-fixture.mjs';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from '../m0.5/session-history-fixture.mjs';

const [installation, executable, sampleCount = '7', transport = 'script', startup = 'fresh', workload = 'text', diagnostics = 'plain'] = process.argv.slice(2);
assert.ok(installation && executable, 'pass the locked DSH installation and release dshr executable');
assert.ok(['script', 'messages'].includes(transport));
const nativeMessages = transport === 'messages';
assert.ok(['fresh', 'initialized', 'resume'].includes(startup) && (startup === 'fresh' || nativeMessages));
const initialized = startup !== 'fresh';
const resume = startup === 'resume';
const exportedHistory = process.env.DSHR_BENCH_HEADLESS_EXPORT === '1';
if (exportedHistory) assert.ok(resume, 'export measurement requires resume');
const priorTurns = resume ? Number(process.env.DSHR_BENCH_PRIOR_TURNS ?? 1000) : 0;
if (resume) assert.ok(Number.isSafeInteger(priorTurns) && priorTurns > 0, 'resume requires a positive turn count');
const priorEvents = completedTextHistory(priorTurns);
const priorMessages = priorEvents.flatMap(({ type, data }) =>
  type === 'user/message' ? [data] : type === 'assistant/message' ? [data.message] : []);
const sessionId = 'bench';
const todoRead = workload === 'todo-read';
const todo = workload === 'todo' || todoRead;
const todoBackend = process.env.DSHR_BENCH_TODO_BACKEND ?? 'dsh';
assert.ok(['dsh', 'rust'].includes(todoBackend));
const searchRead = workload === 'search-read';
const readBackend = process.env.DSHR_BENCH_READ_BACKEND ?? (todoRead ? 'dsh' : 'rust');
assert.ok(['rust', 'dsh'].includes(readBackend));
const readChain = workload === 'read-chain';
const inspectLiveCheckpoints = process.env.DSHR_BENCH_CHECKPOINTS === '1';
if (inspectLiveCheckpoints) assert.ok(readChain && resume && sampleCount === '1',
  'live checkpoint inspection uses one resumed read-chain pair');
const readTool = searchRead || todoRead || readChain;
const fileTools = workload === 'search' || readTool;
const mutations = workload === 'mutations';
const directory = workload === 'directory';
const directoryChain = workload === 'directory-chain';
const toolScenario = toolScenarios[workload] ?? [];
const sequentialTools = directoryChain || readChain;
const expectedRequests = sequentialTools ? toolScenario.length + 1 : readTool || mutations ? 3 : toolScenario.length ? 2 : 1;
assert.ok(workload === 'text' || toolScenario.length && initialized && nativeMessages);
assert.ok(diagnostics === 'plain' || diagnostics === 'stages' && initialized && nativeMessages);
const traceStartup = diagnostics === 'stages';
const traceTool = process.env.DSHR_BENCH_TOOL_PHASES === '1';
if (traceTool) assert.ok(resume && workload === 'todo' && todoBackend === 'dsh',
  'tool phase tracing uses the resumed original todo workload');
const control = process.env.DSHR_BENCH_CONTROL_CLI && resolve(process.env.DSHR_BENCH_CONTROL_CLI);
if (control) assert.ok(initialized && !traceStartup, 'the native control requires a Messages workload');
const controlReadBackend = process.env.DSHR_BENCH_CONTROL_READ_BACKEND;
if (controlReadBackend !== undefined) assert.ok(control && readChain && ['rust', 'dsh'].includes(controlReadBackend),
  'a distinct control read backend requires a paired read-chain');
const compareMetadata = process.env.DSHR_BENCH_COMPARE_DSH_METADATA === '1';
if (compareMetadata) assert.ok(resume && readChain && !control && !traceStartup,
  'request metadata comparison requires a resumed read-chain against official Headless');
const originalReadback = compareMetadata || process.env.DSHR_BENCH_ORIGINAL_LOG_READBACK === '1';
if (originalReadback) assert.ok(initialized, 'original log readback requires initialized Messages cases');
const metadataPlugins = ['session-log-deepseek', 'plugin-package-inventory-deepseek'];
const exactBody = process.env.DSHR_BENCH_EXACT_BODY === '1';
if (exactBody) assert.ok(control, 'byte comparison requires a control CLI');
const traceAgent = process.env.DSHR_BENCH_AGENT_PHASES === '1';
if (traceAgent) assert.ok(control && (sequentialTools || workload === 'text'),
  'agent phase timing requires a paired text or sequential tool workload');
const traceAgentControl = process.env.DSHR_BENCH_AGENT_PHASES_CONTROL === '1';
if (traceAgentControl) assert.ok(traceAgent, 'the agent phase control requires tracing the candidate');
const compareFixtureReader = process.env.DSHR_BENCH_FIXTURE_DATA_EVENTS === '1';
if (compareFixtureReader) assert.ok(traceAgentControl && resume && exactBody && control === resolve(executable),
  'fixture reader comparison requires the same traced CLI, exact requests and resumed history');
const interRunDelayMs = Number(process.env.DSHR_BENCH_PAUSE_MS ?? 0);
assert.ok(Number.isSafeInteger(interRunDelayMs) && interRunDelayMs >= 0);
const thinking = process.env.DSHR_BENCH_THINKING === '1';
if (thinking) assert.ok(startup === 'initialized' && workload === 'todo' && todoBackend === 'rust',
  'thinking benchmark uses an initialized profile and a native todo round trip');
const tracePreload = new URL('../m0.5/headless-startup-trace.mjs', import.meta.url).href;
const loopbackGuard = new URL('../m0.5/loopback-only.mjs', import.meta.url).href;
const stageNames = ['preload', 'compositionStarted', 'profileLoaded', 'compositionReady',
  'packageLoaderStarted', 'packageLoaderReady', 'hostPrepared', 'preflightStarted', 'preflightReady',
  'includeMounted', 'loaderSettled', 'auditReady', 'appReady'];
let startupGraph;
const rust = resolve(executable);
const processTree = process.env.DSHR_PROCESS_TREE_EXE ? resolve(process.env.DSHR_PROCESS_TREE_EXE) : undefined;
const require = createRequire(resolve(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const dshCli = resolve(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const scratchBase = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(scratchBase, { recursive: true });
const root = await mkdtemp(join(scratchBase, 'dshr-cli-bench-'));
const cwd = join(root, 'workspace');
await mkdir(cwd);
if (fileTools) await writeFile(join(cwd, searchFile), 'first line\n' + searchLine + '\n' + (readTool ? lastSearchLine : ''));
if (mutations) await writeFile(join(cwd, mutationFile), mutationInitial);
const response = chunks.join('');
const trials = Number(sampleCount);
assert.ok(Number.isSafeInteger(trials) && trials > 0 && trials % 2 === 1, 'sample count must be a positive odd integer');
const script = join(root, 'script.json');
const patch = join(root, 'benchmark.patch.yml');
const patchWithoutMetadata = join(root, 'benchmark-no-metadata.patch.yml');
const seed = join(root, 'history-seed');
let seedBytes;
let exportEvidence;
let verifyHistoryInRequests = false;
if (!nativeMessages) {
  await writeFile(script, JSON.stringify([{ text: chunks }]));
}

const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const preload = new URL('./dsh-messages-fixture.mjs', import.meta.url).href;
const requests = [];
const fixtureFailures = [];
const connections = new WeakMap();
let nextConnection = 0;
let fixtureUsesDataEvents = false;
let checkpointDirectory;
let liveCheckpointReads = 0;
const server = nativeMessages ? createServer(async (request, response) => {
  const firstByteMs = performance.now();
  try {
    assert.equal(request.method, 'POST');
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    let raw = '';
    request.setEncoding('utf8');
    if (fixtureUsesDataEvents) {
      const ended = once(request, 'end');
      request.on('data', part => { raw += part; });
      await ended;
    } else {
      for await (const part of request) raw += part;
    }
    const bodyReadAt = traceAgent ? performance.now() : undefined;
    const input = JSON.parse(raw);
    assert.equal(input.model, 'deepseek-flash');
    assert.equal(input.stream, true);
    assert.equal(input.thinking.type, thinking ? 'enabled' : 'disabled');
    if (thinking) assert.deepEqual(input.output_config, { effort: 'low' });
    if (verifyHistoryInRequests) {
      assert.ok(input.messages.length > priorMessages.length, 'the resumed user prompt must follow the entire history');
      for (const [index, message] of priorMessages.entries()) {
        const actual = input.messages[index];
        assert.equal(actual.role, message.role);
        assert.equal(actual.content[0].type, 'text');
        assert.equal(actual.content[0].text, message.content[0].text);
      }
    }
    if (checkpointDirectory) verifyLiveCheckpoint(checkpointDirectory, input);
    const answer = messagesAnswer(input, workload, cwd, thinking);
    const readyAt = !resume || traceAgent ? performance.now() : undefined;
    if (traceAgent && !connections.has(request.socket)) connections.set(request.socket, ++nextConnection);
    const metadata = compareMetadata ? {
      sessionLog: input.dsh_session_log,
      pluginPackages: input.dsh_plugin_packages,
    } : undefined;
    let firstBodyWithoutMetadata;
    if (compareMetadata && requests.length === 0) {
      delete input.dsh_session_log;
      delete input.dsh_plugin_packages;
      firstBodyWithoutMetadata = input;
    }
    requests.push({ at: resume ? firstByteMs : readyAt, bytes: Buffer.byteLength(raw),
      ...(traceAgent && { connection: connections.get(request.socket), bodyMs: bodyReadAt - firstByteMs,
        fixtureMs: readyAt - bodyReadAt }),
      metadata, firstBodyWithoutMetadata,
      ...(control && { body: input }),
      ...(exactBody && { digest: createHash('sha256').update(raw).digest('hex') }) });
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    fixtureFailures.push(String(error));
    response.writeHead(400).end();
  }
}) : undefined;
if (server) {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
}
const baseUrl = server ? `http://127.0.0.1:${server.address().port}` : endpoint;
const providerEnv = { ...env, DEEPSEEK_BASE_URL: baseUrl, DEEPSEEK_API_KEY: fixtureKey, DSHR_FIXTURE_MODEL_KEY: fixtureKey };
const officialEnv = server ? { ...providerEnv,
  DSHR_FIXTURE_PORT: String(server.address().port), DSH_AGENTS_HOME: join(root, 'agents') } : providerEnv;
const providerPatch = [
  { id: 'session-title-llm', disabled: true },
  { id: 'llm-deepseek', config: { baseURL: baseUrl, apiKeyEnv: 'DSHR_FIXTURE_MODEL_KEY',
    thinking: thinking ? 'enabled' : 'disabled', reasoningEffort: thinking ? 'low' : 'off' } },
  ...(readChain ? [{ id: 'repeat-tool-reminder', disabled: true }] : []),
];
if (nativeMessages) await writeFile(patch, JSON.stringify(providerPatch));

function requestMetadata(exchanges) {
  const bytes = value => value === undefined ? 0 : Buffer.byteLength(JSON.stringify(value));
  const sessionLogs = exchanges.map(({ metadata }) => bytes(metadata.sessionLog));
  const packages = exchanges.map(({ metadata }) => bytes(metadata.pluginPackages));
  const sum = sizes => sizes.reduce((total, size) => total + size, 0);
  return { firstSessionLogBytes: sessionLogs[0], firstPluginPackagesBytes: packages[0],
    totalSessionLogBytes: sum(sessionLogs), totalPluginPackagesBytes: sum(packages),
    sessionLogRequests: sessionLogs.filter(Boolean).length, pluginPackagesRequests: packages.filter(Boolean).length,
    totalRequestBytes: sum(exchanges.map(exchange => exchange.bytes)) };
}

async function measure(program, args, environment, hasFixture, readTrace = false, expectedWorkers, readAgent = false) {
  const requestsBefore = requests.length;
  const startedAt = Date.now();
  const start = performance.now();
  const child = spawn(processTree ?? program, processTree ? [program, ...args] : args, {
    cwd, env: environment, stdio: ['ignore', 'pipe', 'pipe'], timeout: 55000,
  });
  let stdout = '';
  let stderr = '';
  let firstStdoutMs;
  child.stdout.setEncoding('utf8').on('data', (data) => {
    firstStdoutMs ??= performance.now() - start;
    stdout += data;
  });
  child.stderr.setEncoding('utf8').on('data', (data) => { stderr += data; });
  const [code, signal] = await once(child, 'close');
  const totalMs = performance.now() - start;
  assert.equal(code, 0, `${program} terminated by ${signal} at ${totalMs} ms in ${root}. Loopback requests: ${requests.length - requestsBefore}\n${stderr}\n${stdout}\n${fixtureFailures.join('\n')}`);
  assert.equal(stdout.trim(), response);
  const exchanges = requests.splice(requestsBefore);
  const providerRequests = nativeMessages ? exchanges.length : stderr.split(/\r?\n/).filter((line) => line === called).length;
  if (nativeMessages) assert.equal(providerRequests, expectedRequests);
  if (hasFixture) assert.ok(providerRequests > 0, stderr);
  const firstRequestMs = nativeMessages ? exchanges[0].at - start : undefined;
  const toolRoundTripMs = toolScenario.length ? exchanges.at(-1).at - exchanges[0].at : undefined;
  const toolIntervalsMs = controlReadBackend !== undefined
    ? exchanges.slice(1).map((exchange, index) => exchange.at - exchanges[index].at)
    : undefined;
  let startupStages;
  if (readTrace) {
    const prefix = 'DSHR_HEADLESS_STARTUP ';
    const lines = stderr.split(/\r?\n/).filter(line => line.startsWith(prefix));
    assert.equal(lines.length, 1, stderr);
    const { marks, graph } = JSON.parse(lines[0].slice(prefix.length));
    assert.deepEqual(Object.keys(marks), stageNames);
    assert.ok(graph.some(row => row.id.endsWith('headless-runner') && row.state === 2));
    assert.ok(graph.some(row => row.id.endsWith('llm-deepseek') && row.state === 2));
    assert.deepEqual(graph, startupGraph ??= graph);
    startupStages = Object.fromEntries(stageNames.map((stage, index) => {
      const elapsed = marks[stage] - (index ? marks[stageNames[index - 1]] : 0);
      assert.ok(elapsed >= 0, stage);
      return [stage, elapsed];
    }));
  }
  let tree;
  let ipc;
  let toolPhases;
  const tagged = tag => stderr.split(/\r?\n/).filter(line => line.startsWith(tag)).map(line => JSON.parse(line.slice(tag.length)));
  let agentPhases;
  if (readAgent) {
    const profiles = tagged('DSHR_AGENT_PHASES ');
    assert.equal(profiles.length, 1, stderr);
    [agentPhases] = profiles;
    for (const [tag, prefix] of [['DSHR_SESSION_READ ', 'log'], ['DSHR_SESSION_WRITE ', 'logAppend']]) {
      const logPhases = tagged(tag);
      assert.ok(logPhases.length <= 1, stderr);
      for (const [phase, timing] of Object.entries(logPhases[0] ?? {})) {
        agentPhases[prefix + phase[0].toUpperCase() + phase.slice(1)] = timing;
      }
    }
    for (const [phase, { calls, totalMs }] of Object.entries(agentPhases)) {
      assert.ok(Number.isSafeInteger(calls) && calls >= 0 && Number.isFinite(totalMs) && totalMs >= 0, phase);
      if (calls === 0) assert.equal(totalMs, 0, phase);
    }
    assert.equal(agentPhases.sessionOpen.calls, 1);
    for (const phase of ['historySurface', 'requestProjection', 'requestJson', 'httpPost', 'httpSend', 'httpHeaders']) {
      assert.equal(agentPhases[phase].calls, expectedRequests, phase);
    }
    assert.equal(agentPhases.toolInvoke.calls, toolScenario.length);
    assert.equal(agentPhases.persistenceAppend.calls, agentPhases.sessionCommit.calls);
    assert.equal(agentPhases.responseRead.calls, agentPhases.sseDecode.calls);
  }
  const fixtureTimings = traceAgent ? {
    connections: new Set(exchanges.map(exchange => exchange.connection)).size,
    bodyMs: exchanges.reduce((total, exchange) => total + exchange.bodyMs, 0),
    fixtureMs: exchanges.reduce((total, exchange) => total + exchange.fixtureMs, 0),
  } : undefined;
  if (environment.DSHR_BENCH_TOOL_PHASES === '1') {
    const profiles = tagged('DSHR_TOOL_PHASES ');
    assert.equal(profiles.length, 1, stderr);
    const { worker, exchangeMs, ...host } = profiles[0];
    toolPhases = { ...host, ...worker, transportAndEncodingMs: exchangeMs - worker.totalMs };
    assert.ok(Object.values(toolPhases).every(value => Number.isFinite(value) && value >= 0), stderr);
  }
  if (processTree) {
    const resources = tagged('DSHR_PROCESS_TREE ');
    assert.equal(resources.length, 1, stderr);
    [tree] = resources;
    assert.ok(tree.processes >= 1 && tree.peakCommitBytes > 0);
    if (environment.DSHR_BENCH_IPC === '1') {
      const workers = tagged('DSHR_NODE_IPC ');
      ipc = { workers: workers.length, sentBytes: 0, receivedBytes: 0, sentFrames: 0, receivedFrames: 0 };
      for (const worker of workers) {
        for (const key of ['sentBytes', 'receivedBytes', 'sentFrames', 'receivedFrames']) {
          assert.ok(Number.isSafeInteger(worker[key]) && worker[key] >= 0);
          ipc[key] += worker[key];
        }
      }
      if (expectedWorkers !== undefined) assert.equal(ipc.workers, expectedWorkers);
    }
  }
  return { milliseconds: totalMs, firstStdoutMs, providerRequests, firstRequestMs, toolRoundTripMs, toolIntervalsMs,
    startupStages, toolPhases, agentPhases, fixtureTimings, tree, ipc, startedAt,
    requestBytes: resume ? exchanges[0].bytes : undefined,
    ...(compareMetadata && { requestMetadata: requestMetadata(exchanges),
      firstBodyWithoutMetadata: exchanges[0].firstBodyWithoutMetadata,
      sessionUploads: exchanges.map(({ metadata }) => metadata.sessionLog).filter(Boolean) }),
    requestBodies: control ? exchanges.map(({ body }) => body) : undefined,
    requestDigests: exactBody ? exchanges.map(({ digest }) => digest) : undefined };
}

const warmups = trials === 1 ? 0 : compareMetadata ? 3 : 2;
const samples = [];
const metadataOrders = [
  ['dsh', 'rust', 'dshWithoutMetadata'], ['dshWithoutMetadata', 'dsh', 'rust'], ['rust', 'dshWithoutMetadata', 'dsh'],
  ['dsh', 'dshWithoutMetadata', 'rust'], ['rust', 'dsh', 'dshWithoutMetadata'], ['dshWithoutMetadata', 'rust', 'dsh'],
];
let initialSetupMs;
let logicalLogsRead = 0;
let originalLogsRead = 0;
function inspectCli(...args) {
  const result = spawnSync(rust, args, { cwd, encoding: 'utf8', timeout: 20_000, maxBuffer: 24 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}

function inspectLog(folder) {
  const snapshots = inspectCli('list', '--data-dir', folder);
  assert.equal(snapshots.length, 1);
  return inspectCli('history', '--data-dir', folder, '--session', snapshots[0].header.id);
}

function verifyLiveCheckpoint(folder, request) {
  const results = request.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result');
  const { events } = inspectCli('history', '--data-dir', folder, '--session', sessionId);
  const currentTurn = events.slice(priorEvents.length);
  assert.ok(currentTurn.some(event => event.type === 'request/header'));
  assert.ok(currentTurn.some(event => event.type === 'user/message' && event.data.content[0].text === prompt));
  assert.equal(currentTurn.filter(event => event.type === 'step/start').length, results.length + 1);
  assert.equal(currentTurn.filter(event => event.type === 'step/end').length, results.length);
  assert.deepEqual(currentTurn.filter(event => event.type === 'tool/result').map(event => event.data.message.toolCallId),
    results.map(result => result.tool_use_id));
  liveCheckpointReads += 1;
}

function verifyLogicalLog({ header, events: history }, startedAt) {
  if (resume) {
    assert.equal(header.id, sessionId);
    assert.deepEqual(history.slice(0, priorEvents.length), priorEvents);
  }
  const events = history.slice(priorEvents.length);
  for (const type of ['turn/start', 'turn/end']) {
    assert.deepEqual(events.filter(event => event.type === type).map(event => event.data.turn), [priorTurns + 1]);
  }
  assert.equal(events.find(({ type }) => type === 'user/message').data.content[0].text, prompt);
  const assistant = events.findLast(({ type }) => type === 'assistant/message');
  assert.equal(assistant.data.message.content.filter(({ type }) => type === 'text').map(({ text }) => text).join(''), response);
  if (thinking) {
    const steps = events.filter(({ type }) => type === 'assistant/message');
    assert.equal(steps.length, expectedRequests);
    for (const { data } of steps) {
      assert.deepEqual(data.message.content[0], { type: 'reasoning', text: reasoningPieces.join('') });
      assert.deepEqual(data.message.source.replayState.blocks[0], { type: 'reasoning', signature: reasoningSignature });
    }
  }
  if (todo) {
    const toolRecords = events.filter(({ type, data }) => type === 'todo/write'
      || type === 'tool/call' && data.callId === todoCallId
      || type === 'tool/result' && data.message.toolCallId === todoCallId);
    assert.deepEqual(toolRecords.map(({ type }) => type), ['tool/call', 'todo/write', 'tool/result']);
    assert.equal(toolRecords[0].data.callId, todoCallId);
    assert.deepEqual(toolRecords[1].data.todos, todoItems);
    assert.equal(toolRecords[2].data.message.toolCallId, todoCallId);
    assert.equal(toolRecords[2].data.message.isError, false);
    assert.equal(toolRecords[2].data.message.content[0].text, todoResponse);
  }
  if (fileTools || mutations) {
    const calls = events.filter(event => event.type === 'tool/call').map(event => event.data);
    const results = events.filter(event => event.type === 'tool/result').map(event => event.data);
    assert.equal(calls.length, toolScenario.length);
    assert.equal(results.length, toolScenario.length);
    for (const item of toolScenario.filter(tool => tool.name !== 'todo_write')) {
      const call = calls.find(call => call.callId === item.id);
      const result = results.find(result => result.message.toolCallId === item.id);
      assert.equal(call.name, item.name);
      assert.deepEqual(JSON.parse(call.arguments), item.args);
      assert.equal(result.message.isError, false);
      assert.equal(result.message.content[0].text, toolText(item, cwd));
      if (mutations) {
        const path = join(cwd, mutationFile);
        assert.deepEqual(result.meta, { path, ...(item.name === 'write' ? { operation: 'update' } : {}),
          diffs: [{ path, oldText: item.oldText, newText: item.newText }],
        });
      } else if (item.name === 'read') {
        assert.equal(result.meta.path, join(cwd, searchFile));
        assert.equal(result.meta.offset, 2);
        assert.equal(result.meta.totalLines, 3);
        assert.deepEqual(result.meta.lines, [{ number: 2, text: searchLine }, { number: 3, text: lastSearchLine }]);
      } else {
        assert.equal(result.meta.total, 1);
        if (item.name === 'glob') assert.deepEqual(result.meta.paths, [searchFile]);
        else assert.deepEqual(result.meta.files, [{ path: searchFile, matches: [{ lineNumber: 2, line: searchLine }] }]);
      }
    }
  }
  if (directory || directoryChain) {
    const calls = events.filter(({ type }) => type === 'tool/call');
    const results = events.filter(({ type }) => type === 'tool/result');
    assert.equal(calls.length, toolScenario.length);
    assert.equal(results.length, toolScenario.length);
    for (const [index, item] of toolScenario.entries()) {
      assert.equal(calls[index].data.name, item.name);
      assert.equal(calls[index].data.callId, item.id);
      assert.deepEqual(JSON.parse(calls[index].data.arguments), item.args);
      assert.equal(results[index].data.message.toolCallId, item.id);
      assert.equal(results[index].data.message.isError, false);
      assert.equal(results[index].data.message.content[0].text, cwd);
    }
    assert.ok(!events.some(event => event.type === 'working-directory/change'));
  }
  logicalLogsRead += 1;
  const firstResult = events.find(({ type }) => type === 'tool/result');
  if (resume && firstResult) {
    const call = events.find(({ seq }) => seq === firstResult.sourceEventSeqs[0]);
    assert.equal(call.type, 'tool/call');
    assert.ok(firstResult.time >= call.time && call.time >= startedAt);
    return { firstToolEventMs: firstResult.time - startedAt, firstToolCallMs: firstResult.time - call.time };
  }
  return {};
}

function verifySessionUploads(history, uploads) {
  const accepted = history.events.filter(event => event.type === 'session-log-deepseek/delivery-accepted');
  assert.equal(accepted.length, uploads.length);
  let afterSeq = -1;
  for (const [index, upload] of uploads.entries()) {
    assert.equal(upload.version, 1);
    assert.equal(upload.sessionFormatVersion, history.header.version);
    assert.equal(upload.session.id, history.header.id);
    assert.equal(upload.afterSeq, afterSeq);
    assert.ok(upload.throughSeq > afterSeq && upload.throughSeq < accepted[index].seq);
    assert.equal(upload.events.length, upload.throughSeq - afterSeq);
    assert.deepEqual(upload.events.map(event => event.seq),
      history.events.slice(afterSeq + 1, upload.throughSeq + 1).map(event => event.seq));
    assert.deepEqual(accepted[index].data, { sessionId: upload.session.id,
      sessionFormatVersion: upload.sessionFormatVersion, throughSeq: upload.throughSeq });
    afterSeq = upload.throughSeq;
  }
}
try {
  if (initialized) {
    const home = join(root, 'prepared-dsh');
    const setupSessions = join(root, 'setup-sessions');
    await writeFile(patch, JSON.stringify([...providerPatch,
      { id: 'session-persistence-jsonl', config: { root: setupSessions } }]));
    const setup = await measure(process.execPath, ['--import', loopbackGuard,
      dshCli, '--profile', 'headless', '--patch', patch, prompt], {
      ...officialEnv,
      DSH_HOME: home, DSH_TELEMETRY_MODE: 'DISABLED',
    }, true);
    initialSetupMs = setup.milliseconds;
    if (resume) {
      if (!exportedHistory) {
        const head = inspectLog(setupSessions).events.find(event => event.surfaceOp !== undefined);
        assert.equal(head.type, 'system/message');
        priorEvents.splice(2, 0, head);
        priorEvents.forEach((event, seq) => Object.assign(event, { seq, time: historyTime + seq }));
      }
      const source = exportedHistory ? join(root, 'legacy-data') : seed;
      const sourcePath = await withDshHistory(installation, source, 'zstd', async store => {
        await writeHistory(store, sessionId, cwd, priorEvents);
        const stored = await store.stat(sessionId);
        return stored.location.path;
      });
      let seedPath = sourcePath;
      if (exportedHistory) {
        const digest = async () => createHash('sha256').update(await readFile(sourcePath)).digest('hex');
        const sha = await digest();
        const started = performance.now();
        const exported = inspectCli('export-headless', '--data-dir', source, '--session', sessionId, '--output-data-dir', seed);
        const exportMs = performance.now() - started;
        assert.equal(exported.systemHeadAdded, true);
        assert.equal(await digest(), sha);
        const { events } = inspectLog(seed);
        let head;
        const expected = priorEvents.map((event, index) => ({ ...event, seq: index + Number(index >= 2) }));
        expected.splice(2, 0, head = events[2]);
        assert.equal(head.type, 'system/message');
        assert.deepEqual(head.data.message.content, []);
        assert.deepEqual(events, expected);
        priorEvents.splice(0, priorEvents.length, ...events);
        seedPath = exported.path;
        exportEvidence = { exportMs, sourceUnchanged: true, insertedEmptySystemHead: true };
      }
      seedBytes = (await stat(seedPath)).size;
    }
  }
  verifyHistoryInRequests = resume;
  for (let index = 0; index < warmups + trials; index += 1) {
    const upstreamHome = join(root, initialized ? 'prepared-dsh' : `dsh-${index}`);
    const upstreamSessions = initialized ? join(root, `upstream-sessions-${index}`) : join(upstreamHome, 'sessions');
    const rustHome = join(root, `rust-${index}`);
    const sessionsWithoutMetadata = join(root, `upstream-no-metadata-sessions-${index}`);
    if (resume) {
      await cp(seed, upstreamSessions, { recursive: true });
      await cp(seed, rustHome, { recursive: true });
    }
    if (compareMetadata) {
      await cp(seed, sessionsWithoutMetadata, { recursive: true });
      await writeFile(patchWithoutMetadata, JSON.stringify([...providerPatch,
        ...metadataPlugins.map(id => ({ id, disabled: true })),
        { id: 'session-persistence-jsonl', config: { root: sessionsWithoutMetadata } }]));
    }
    if (initialized) await writeFile(patch, JSON.stringify([...providerPatch,
      { id: 'session-persistence-jsonl', config: { root: upstreamSessions } }]));
    const upstreamArgs = profilePatch => nativeMessages ? ['--import', loopbackGuard,
      ...(traceStartup ? ['--import', tracePreload] : []), dshCli, '--profile', 'headless',
      '--patch', profilePatch, ...(resume ? ['--session-id', sessionId] : []), prompt]
      : ['--import', preload, dshCli, '--profile', 'headless', prompt];
    const runDsh = (profilePatch = patch) => control ? runNative(control, upstreamSessions) : measure(process.execPath, upstreamArgs(profilePatch), {
      ...officialEnv, DSH_HOME: upstreamHome, DSH_TELEMETRY_MODE: 'DISABLED',
      DSHR_MESSAGES_FIXTURE: nativeMessages ? '0' : '1',
      ...(traceStartup ? { DSHR_TRACE_INSTALL: resolve(installation) } : {}),
    }, true, traceStartup);
    const modelArgs = nativeMessages ? ['--model', 'deepseek-flash', ...(thinking ? ['--reasoning-effort', 'low'] : [])] : ['--script', script];
    const toolArgs = toolScenario.length ? ['--dsh-install', resolve(installation),
      ...[...new Set(toolScenario.map(tool => tool.name))].flatMap(name => ['--allow-tool', name])] : [];
    const runNative = (exe, dataDir, candidate = false) => {
      const originalTodo = todo && (!candidate || todoBackend === 'dsh');
      const originalDirectory = directory && !candidate;
      const reader = candidate ? readBackend : controlReadBackend ?? readBackend;
      const workers = Number(originalTodo || (readTool && reader === 'dsh') || originalDirectory);
      return measure(exe, ['run', '--data-dir', dataDir, '--session', sessionId, ...modelArgs, ...toolArgs,
        ...(readTool ? ['--read-backend', reader] : []),
        ...(originalTodo ? ['--dsh-tools'] : []),
        ...(originalDirectory ? ['--working-directory-backend', 'dsh'] : []), '--', prompt],
      { ...providerEnv, ...(processTree ? { DSHR_BENCH_IPC: '1' } : {}),
        ...(traceTool ? { DSHR_BENCH_TOOL_PHASES: '1' } : {}) }, false, false, workers, traceAgent && (candidate || traceAgentControl));
    };
    const checked = async (start, dataDir, useDataEvents = false) => {
      fixtureUsesDataEvents = useDataEvents;
      const file = join(cwd, mutationFile);
      if (mutations) await writeFile(file, mutationInitial);
      if (interRunDelayMs) await setTimeout(interRunDelayMs);
      if (inspectLiveCheckpoints) checkpointDirectory = dataDir;
      let result;
      try {
        result = await start();
      } finally {
        checkpointDirectory = undefined;
      }
      if (mutations) assert.equal(await readFile(file, 'utf8'), mutationFinal);
      return result;
    };
    const runRust = () => runNative(rust, rustHome, true);
    let dsh;
    let native;
    let withoutMetadata;
    let metadataOrder;
    if (compareMetadata) {
      const runs = { dsh: () => checked(runDsh, upstreamSessions), rust: () => checked(runRust, rustHome),
        dshWithoutMetadata: () => checked(() => runDsh(patchWithoutMetadata), sessionsWithoutMetadata) };
      metadataOrder = metadataOrders[index % metadataOrders.length];
      const results = {};
      for (const variant of metadataOrder) results[variant] = await runs[variant]();
      ({ dsh, rust: native, dshWithoutMetadata: withoutMetadata } = results);
      assert.ok(dsh.requestMetadata.firstSessionLogBytes > 0 && dsh.requestMetadata.firstPluginPackagesBytes > 0);
      for (const result of [withoutMetadata, native]) {
        assert.equal(result.requestMetadata.sessionLogRequests, 0);
        assert.equal(result.requestMetadata.pluginPackagesRequests, 0);
      }
      assert.deepEqual(dsh.firstBodyWithoutMetadata, withoutMetadata.firstBodyWithoutMetadata,
        'the official first model payload changed beyond the two metadata fields');
    } else if (index % 2 === 0) {
      dsh = await checked(runDsh, upstreamSessions);
      native = await checked(runRust, rustHome, compareFixtureReader);
    } else {
      native = await checked(runRust, rustHome, compareFixtureReader);
      dsh = await checked(runDsh, upstreamSessions);
    }
    if (control) assert.deepEqual(dsh.requestBodies, native.requestBodies, 'model request JSON changed');
    if (exactBody) assert.deepEqual(dsh.requestDigests, native.requestDigests, 'model request bytes changed');
    if (nativeMessages) {
      const logs = [[upstreamSessions, dsh], [rustHome, native]];
      if (compareMetadata) logs.push([sessionsWithoutMetadata, withoutMetadata]);
      for (const [folder, result] of logs) {
        const entries = await readdir(folder, { recursive: true, withFileTypes: true });
        assert.equal(entries.filter((entry) => entry.isFile() && entry.name === 'session.v4.jsonl.zstd').length, 1);
        if (initialized && index >= warmups) {
          const history = inspectLog(folder);
          Object.assign(result, verifyLogicalLog(history, result.startedAt));
          if (compareMetadata) verifySessionUploads(history, result.sessionUploads);
          if (originalReadback) {
            await withDshHistory(installation, folder, 'zstd', async store => {
              const handle = await store.open(history.header.id, 'read');
              try {
                assert.deepEqual((await handle.read()).events, history.events);
              } finally {
                await handle.close();
              }
            });
            originalLogsRead += 1;
          }
        }
      }
    }
    if (index >= warmups) samples.push({ dshMs: dsh.milliseconds, rustMs: native.milliseconds,
      dshFirstStdoutMs: dsh.firstStdoutMs, rustFirstStdoutMs: native.firstStdoutMs,
      dshFirstRequestMs: dsh.firstRequestMs, rustFirstRequestMs: native.firstRequestMs,
      dshToolRoundTripMs: dsh.toolRoundTripMs, rustToolRoundTripMs: native.toolRoundTripMs,
      ...(controlReadBackend !== undefined && { controlToolIntervalsMs: dsh.toolIntervalsMs,
        rustToolIntervalsMs: native.toolIntervalsMs }),
      ...(resume ? { dshFirstToolEventMs: dsh.firstToolEventMs, rustFirstToolEventMs: native.firstToolEventMs,
        dshFirstToolCallMs: dsh.firstToolCallMs, rustFirstToolCallMs: native.firstToolCallMs,
        dshFirstRequestBytes: dsh.requestBytes, rustFirstRequestBytes: native.requestBytes } : {}),
      dshProviderRequests: dsh.providerRequests, rustProviderRequests: native.providerRequests,
      ...(compareMetadata ? { metadataOrder, dshRequestMetadata: dsh.requestMetadata,
        dshWithoutMetadataRequestMetadata: withoutMetadata.requestMetadata, rustRequestMetadata: native.requestMetadata,
        dshWithoutMetadataMs: withoutMetadata.milliseconds, dshWithoutMetadataFirstRequestMs: withoutMetadata.firstRequestMs,
        dshWithoutMetadataFirstRequestBytes: withoutMetadata.requestBytes, dshWithoutMetadataProcessTree: withoutMetadata.tree } : {}),
      ...(traceStartup ? { dshStartupStagesMs: dsh.startupStages } : {}),
      ...(traceTool ? { rustToolPhases: native.toolPhases, ...(control && { dshToolPhases: dsh.toolPhases }) } : {}),
      ...(traceAgent ? { rustAgentPhases: native.agentPhases,
        rustFixtureTimings: native.fixtureTimings, controlFixtureTimings: dsh.fixtureTimings } : {}),
      ...(traceAgentControl ? { controlAgentPhases: dsh.agentPhases } : {}),
      ...(processTree ? { dshProcessTree: dsh.tree, rustProcessTree: native.tree, rustNodeIpc: native.ipc,
        ...(control && { dshNodeIpc: dsh.ipc }) } : {}) });
  }
} finally {
  if (server) {
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  }
}

const median = (key) => samples.map((row) => row[key]).sort((a, b) => a - b)[Math.floor(trials / 2)];
const p95 = (key) => samples.map((row) => row[key]).sort((a, b) => a - b)[Math.ceil(trials * 0.95) - 1];
const stageSummary = traceStartup ? Object.fromEntries(stageNames.map(stage => {
  const values = samples.map(sample => sample.dshStartupStagesMs[stage]).sort((a, b) => a - b);
  return [stage, { p50: values[Math.floor(trials / 2)], p95: values[Math.ceil(trials * 0.95) - 1] }];
})) : undefined;
function resourceSummary(field) {
  return Object.fromEntries(Object.keys(samples[0][field]).map(key => {
    const values = samples.map(sample => sample[field][key]).sort((a, b) => a - b);
    return [key, { p50: values[Math.floor(trials / 2)], p95: values[Math.ceil(trials * 0.95) - 1] }];
  }));
}
function summarizeAgentPhases(field) {
  return Object.fromEntries(Object.keys(samples[0][field]).map(phase => {
    const durations = samples.map(sample => sample[field][phase].totalMs).sort((a, b) => a - b);
    const callCounts = samples.map(sample => sample[field][phase].calls);
    return [phase, {
      minCalls: Math.min(...callCounts), maxCalls: Math.max(...callCounts),
      p50: durations[Math.floor(trials / 2)], p95: durations[Math.ceil(trials * 0.95) - 1],
    }];
  }));
}
if (inspectLiveCheckpoints) assert.equal(liveCheckpointReads, expectedRequests * 2);
const report = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
  arch: arch(), processor: cpus().at(0)?.model, wallClock: 'process launch to exit, including session persistence',
  cliSha256: createHash('sha256').update(await readFile(rust)).digest('hex'),
  ...(inspectLiveCheckpoints && { checkpointInspection: { liveCheckpointReads,
    scope: 'durable log read before each reply; measurements include inspection overhead' } }),
  ...(compareFixtureReader && { fixtureBodyReaders: { control: 'async iterator', rust: 'data events' } }),
  ...(traceAgent && { agentPhaseSummaryMs: summarizeAgentPhases('rustAgentPhases'),
    rustFixtureSummary: resourceSummary('rustFixtureTimings'),
    controlFixtureSummary: resourceSummary('controlFixtureTimings') }),
  ...(traceAgentControl && { controlAgentPhaseSummaryMs: summarizeAgentPhases('controlAgentPhases') }),
  ...(control && { controlCliSha256: createHash('sha256').update(await readFile(control)).digest('hex') }),
  ...(compareMetadata && { requestMetadataComparison: {
    officialPluginsDisabledInSecondVariant: metadataPlugins,
    officialFirstRequestEqualWithoutMetadata: true,
    uploadedRangesAndAcceptanceMarkersVerified: true,
    originalMetadataLogsRead: originalLogsRead,
    observations: { dsh: resourceSummary('dshRequestMetadata'),
      dshWithoutMetadata: resourceSummary('dshWithoutMetadataRequestMetadata'), rust: resourceSummary('rustRequestMetadata') },
    dshWithoutMetadataFirstRequestBytes: { p50: median('dshWithoutMetadataFirstRequestBytes'),
      p95: p95('dshWithoutMetadataFirstRequestBytes') },
    dshWithoutMetadataMs: { p50: median('dshWithoutMetadataMs'), p95: p95('dshWithoutMetadataMs') },
    dshWithoutMetadataFirstRequestMs: { p50: median('dshWithoutMetadataFirstRequestMs'), p95: p95('dshWithoutMetadataFirstRequestMs') },
    ...(processTree && { dshWithoutMetadataProcessTree: resourceSummary('dshWithoutMetadataProcessTree') }),
  } }),
  workload: { warmups, trials, ...(interRunDelayMs ? { interRunDelayMs } : {}), freshDataDirectoryPerProcess: !resume, initializedDshProfile: initialized,
    ...(resume ? { seededDirectoryPerProcess: true, priorTurns, priorEvents: priorEvents.length,
      seedZstandardBytes: seedBytes, originalEventsAndRequestHistoryVerified: true } : {}),
    ...(exportEvidence ? { headlessExport: exportEvidence } : {}),
    tools: toolScenario.length, ...(todo ? { sameToolUsed: 'todo_write', todoBackend, toolCallAndResultVerified: true } : {}),
    ...(thinking ? { reasoningEffort: 'low', reasoningFragmentsPerResponse: reasoningPieces.length, reasoningAndSignatureVerified: true } : {}),
    ...(fileTools || mutations ? { sameToolsUsed: toolScenario.map(tool => tool.name), toolCallsResultsAndMetadataVerified: true } : {}),
    ...(directory || directoryChain ? { sameToolUsed: 'working_directory', toolCallAndResultVerified: true } : {}),
    ...(sequentialTools ? { sequentialToolCalls: toolScenario.length, requestsPerRun: expectedRequests } : {}),
    ...(mutations ? { persistedFileBytesVerified: true, requestsPerRun: expectedRequests } : {}),
    ...(todoRead ? { readAfterTodo: true, requestsPerRun: expectedRequests, readBackend } : {}),
    ...(searchRead ? { readAfterSearchResults: true, requestsPerRun: expectedRequests, readBackend } : {}),
    ...(readChain ? { readBackend, controlReadBackend, repeatToolReminderDisabled: true } : {}),
    fixedAnswerVerified: true, sameHttpMessagesFixture: nativeMessages,
    bothLogsVerified: nativeMessages, logicalLogsRead, ...(originalReadback && { originalLogsRead }),
    ...(initialized ? { initialSetupMs } : {}) },
  paths: nativeMessages ? { dsh: controlReadBackend === undefined ? 'released Headless, title model disabled, Messages over loopback'
    : `Rust Core with ${controlReadBackend} text read, WinHTTP Messages over same endpoint`,
    rust: todoRead ? `Rust Core with ${todoBackend} todo tool and ${readBackend} text read, WinHTTP Messages over same endpoint`
      : todo ? `Rust Core with ${todoBackend} todo tool, WinHTTP Messages over same endpoint`
      : readChain ? `Rust Core with ${readBackend} text read, WinHTTP Messages over same endpoint`
      : searchRead && readBackend === 'dsh' ? 'Rust search and file authorization with original Node read, WinHTTP Messages over same endpoint'
      : 'native Windows CLI, WinHTTP Messages over same endpoint' }
    : { dsh: 'released full headless profile and provider adapter with in-memory Messages SSE', rust: 'current native CLI and in-process scripted adapter' },
  comparableFeatureSet: false,
  ...(traceStartup ? { headlessStartupTrace: {
    scope: 'pinned Headless with diagnostic source markers, elapsed milliseconds since previous stage',
    graph: startupGraph, stages: stageSummary,
  } } : {}),
  ...(traceTool ? { rustToolPhaseSummary: resourceSummary('rustToolPhases'),
    ...(control && { controlToolPhaseSummary: resourceSummary('dshToolPhases') }) } : {}),
  ...(processTree ? { resourceSummary: {
    scope: 'Windows Job Object from prior to process resume through complete process-tree exit; IPC from complete Rust/Node frames',
    dsh: resourceSummary('dshProcessTree'), rust: resourceSummary('rustProcessTree'), rustNodeIpc: resourceSummary('rustNodeIpc'),
    ...(control && { dshNodeIpc: resourceSummary('dshNodeIpc') }),
  } } : {}),
  mediansMs: { dsh: median('dshMs'), rust: median('rustMs'),
    dshFirstStdout: median('dshFirstStdoutMs'), rustFirstStdout: median('rustFirstStdoutMs'),
    ...(toolScenario.length ? { dshToolRoundTrip: median('dshToolRoundTripMs'), rustToolRoundTrip: median('rustToolRoundTripMs') } : {}),
    ...(resume && toolScenario.length ? { dshFirstToolEvent: median('dshFirstToolEventMs'), rustFirstToolEvent: median('rustFirstToolEventMs'),
      dshFirstToolCall: median('dshFirstToolCallMs'), rustFirstToolCall: median('rustFirstToolCallMs') } : {}),
    ...(nativeMessages ? { dshFirstRequest: median('dshFirstRequestMs'), rustFirstRequest: median('rustFirstRequestMs') } : {}) },
  p95Ms: { dsh: p95('dshMs'), rust: p95('rustMs'),
    dshFirstStdout: p95('dshFirstStdoutMs'), rustFirstStdout: p95('rustFirstStdoutMs'),
    ...(toolScenario.length ? { dshToolRoundTrip: p95('dshToolRoundTripMs'), rustToolRoundTrip: p95('rustToolRoundTripMs') } : {}),
    ...(resume && toolScenario.length ? { dshFirstToolEvent: p95('dshFirstToolEventMs'), rustFirstToolEvent: p95('rustFirstToolEventMs'),
      dshFirstToolCall: p95('dshFirstToolCallMs'), rustFirstToolCall: p95('rustFirstToolCallMs') } : {}),
    ...(nativeMessages ? { dshFirstRequest: p95('dshFirstRequestMs'), rustFirstRequest: p95('rustFirstRequestMs') } : {}) }, samples,
};
if (control) {
  const rename = object => Object.fromEntries(Object.entries(object).map(([key, value]) => [
    key.startsWith('dsh') ? 'control' + key.slice(3) : key, value,
  ]));
  report.paths.dsh = control === rust && todo
    ? 'same Rust CLI binary with the original todo tool selected by --dsh-tools'
    : control === rust && directory
      ? 'same Rust CLI binary with the original tool selected by --working-directory-backend dsh'
      : 'control build of the Rust CLI with the same workload';
  report.paths = rename(report.paths);
  report.comparableFeatureSet = true;
  report.workload.modelRequestJsonEqual = true;
  if (exactBody) report.workload.modelRequestBytesEqual = true;
  report.samples = report.samples.map(rename);
  report.mediansMs = rename(report.mediansMs);
  report.p95Ms = rename(report.p95Ms);
  if (report.resourceSummary) report.resourceSummary = rename(report.resourceSummary);
}
console.log(JSON.stringify(report, null, 2));
