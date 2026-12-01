import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createHash } from 'node:crypto';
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
assert.ok(installation && report, 'pass the locked DSH installation and evidence path');
const install = resolve(installation);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-tool-workflow', 'dsh-workflow-ptc', 'dsh-jobs-local', 'dsh-tool-jobs']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}

const root = await privateShellRoot(join(tmpdir(), 'dshr-workflow-background-'));
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const cli = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const task = 'Run the isolated background workflow fixture.';
const childPrompt = 'Return the isolated background child response.';
const marker = 'fixed background workflow value';
const workflowCall = 'fixture_workflow_background';
const shellCall = 'fixture_pwsh_background';
const jobTools = ['job_list', 'job_output', 'job_kill'];
const cases = {
  foreground: { requests: 2, stop: 'completed' },
  collect: { requests: 5, status: 'completed', cause: 'producer', stop: 'completed' },
  kill: { requests: 4, status: 'killed', cause: 'kill', stop: 'cancelled' },
  teardown: { requests: 2, status: 'killed', cause: 'teardown', stop: 'cancelled' },
  notify: { requests: 3, status: 'completed', cause: 'producer', stop: 'completed' },
  shared: { requests: 4, status: 'killed', cause: 'teardown', stop: 'cancelled' },
  stalled: { requests: 2, status: 'killed', cause: 'teardown', stop: 'cancelled' },
};

let active;
const call = (name, id, args) => ({ name, id, args });
const resultText = (blocks, id) => {
  const result = blocks.find(block => block.type === 'tool_result' && block.tool_use_id === id);
  assert.ok(result && !result.is_error, JSON.stringify(result));
  return typeof result.content === 'string' ? result.content : result.content.map(block => block.text).join('');
};

async function rootReply(run, input, blocks) {
  assert.ok([...jobTools, 'workflow'].every(name => input.tools.some(tool => tool.name === name)));
  const step = run.rootRequests++;
  if (step === 0) {
    run.schemas = input.tools.filter(tool => [...jobTools, 'workflow'].includes(tool.name));
    assert.equal(run.schemas.find(tool => tool.name === 'workflow').input_schema.properties.run_in_background?.type,
      'boolean', 'workflow must advertise background execution with the job tools');
    return call('workflow', workflowCall, {
      ...(run.mode !== 'foreground' && { run_in_background: true }),
      meta: { name: 'background-fixture', description: 'Run one isolated child and return its output.' },
      script: `phase('isolated fixture'); const child = await agent(${JSON.stringify(childPrompt)});\nreturn { marker: ${JSON.stringify(marker)}, child };`,
    });
  }
  if (step === 1) {
    const text = resultText(blocks, workflowCall);
    if (run.mode === 'foreground') {
      assert.ok(text.includes(marker) && text.includes(chunks.join('')), text);
      run.output = text;
      return undefined;
    }
    run.id = text.match(/started in the background as job (workflow-[a-f0-9]{16})\./)?.[1];
    assert.ok(run.id, text);
    assert.ok(!text.includes(marker));
    await Promise.race([run.started.promise, delay(6_000, undefined, { ref: false }).then(() => {
      throw new Error('workflow child did not start while the parent model request was active');
    })]);
    if (run.mode === 'collect') return call('job_list', 'fixture_list', {});
    if (run.mode === 'kill') return call('job_kill', 'fixture_kill', { job_id: run.id });
    if (run.mode === 'notify') {
      run.release.resolve();
      await run.replied.promise;
      await delay(1000);
    }
    if (run.mode === 'shared') return call('pwsh', shellCall, {
      description: 'Wait in the isolated background shell fixture',
      command: "Start-Sleep -Seconds 25; Write-Output 'shell fixture finished'", run_in_background: true,
    });
    if (run.mode === 'teardown') void delay(2500, undefined, { ref: false }).then(run.release.resolve);
    return undefined;
  }
  if (run.mode === 'collect') {
    if (step === 2) {
      const text = resultText(blocks, 'fixture_list');
      assert.match(text, /running/);
      assert.ok(text.includes(run.id));
      void delay(450).then(run.release.resolve);
      return call('job_output', 'fixture_output', { job_id: run.id, wait: true, timeout_ms: 10_000 });
    }
    if (step === 3) {
      const text = resultText(blocks, 'fixture_output');
      assert.ok(text.includes(marker) && text.includes(chunks.join('')), text);
      assert.match(text, /completed/);
      run.output = text.replaceAll(run.id, '<job>');
      return call('job_output', 'fixture_output_again', { job_id: run.id });
    }
    assert.ok(!resultText(blocks, 'fixture_output_again').includes(marker));
  } else if (run.mode === 'kill') {
    if (step === 2) {
      assert.ok(resultText(blocks, 'fixture_kill').includes(run.id));
      return call('job_output', 'fixture_killed_output', { job_id: run.id, wait: true, timeout_ms: 10_000 });
    }
    const text = resultText(blocks, 'fixture_killed_output');
    assert.match(text, /killed/);
    assert.ok(!text.includes(marker));
  } else if (run.mode === 'notify') {
    const notices = blocks.filter(block => block.type === 'text' && block.text.includes(marker));
    assert.equal(notices.length, 1, JSON.stringify(notices));
    assert.ok(notices[0].text.includes(run.id));
  } else if (run.mode === 'shared') {
    if (step === 2) {
      const text = resultText(blocks, shellCall);
      run.shellId = text.match(/started background job (pwsh-[a-f0-9]{16})/)?.[1];
      assert.ok(run.shellId, text);
      return call('job_list', 'fixture_shared_list', {});
    }
    const text = resultText(blocks, 'fixture_shared_list');
    assert.ok(text.includes(run.id) && text.includes(run.shellId), text);
    void delay(2500, undefined, { ref: false }).then(run.release.resolve);
  } else assert.fail(`unexpected root request ${step} in ${run.mode}`);
  return undefined;
}

const server = createServer(async (request, response) => {
  const run = active;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const data = [];
    for await (const part of request) data.push(part);
    const input = JSON.parse(Buffer.concat(data));
    const blocks = input.messages.flatMap(message => message.content);
    const child = blocks.some(block => block.type === 'text' && block.text === childPrompt);
    let next;
    if (child) {
      assert.equal(++run.childRequests, 1);
      run.started.resolve();
      if (run.mode === 'foreground') run.release.resolve();
      const sent = await Promise.race([run.release.promise.then(() => true), once(response, 'close').then(() => false)]);
      if (!sent) { run.childCancelled = true; return; }
    } else {
      assert.ok(blocks.some(block => block.type === 'text' && block.text === task));
      next = await rootReply(run, input, blocks);
    }
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    response.end(messagesAnswer(filtered, next ? [next] : 'text', undefined, false, child ? childPrompt : task));
    if (child) run.replied.resolve();
  } catch (error) {
    run.error ??= error;
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');

const endpoint = 'http://127.0.0.1:' + server.address().port;
const inherited = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata'].includes(name.toLowerCase())));

async function history(data, id) {
  return withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return { header: handle.header, events: (await handle.read()).events }; }
    finally { await handle.close(); }
  });
}

async function verify(mode, program, measure = false) {
  const direction = program ? 'rust' : 'official';
  const directory = await mkdtemp(join(root, `${direction}-${mode}-`));
  const workspace = join(directory, 'workspace'), data = join(directory, 'sessions');
  const patch = join(directory, 'patch.yml');
  await mkdir(workspace, { recursive: true });
  await writeFile(patch, JSON.stringify([
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { baseURL: endpoint, reasoningEffort: 'off' } },
    { id: 'tool-workflow', config: { enableRunInBackground: true } },
    ...['session-title-llm', 'agent-instructions', 'llm-retry'].map(id => ({ id, disabled: true })),
    { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  const run = active = { mode, rootRequests: 0, childRequests: 0, started: Promise.withResolvers(),
    release: Promise.withResolvers(), replied: Promise.withResolvers() };
  const env = { ...inherited, DSH_HOME: join(directory, 'home'), DSH_AGENTS_HOME: join(directory, 'agents'),
    DSH_TELEMETRY_DISABLED: '1', DEEPSEEK_API_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(server.address().port) };
  const stalled = mode === 'stalled' && !program;
  const timeout = mode === 'stalled' ? 24_000 : 48_000;
  const meter = (measure || mode === 'stalled') && process.env.DSHR_PROCESS_TREE_EXE;
  if (measure || mode === 'stalled') assert.ok(meter, 'pass the Windows process tree wrapper');
  const profile = join(directory, 'profile.json');
  if (program) await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home: env.DSH_HOME, patches: [patch] } }));
  const grants = ['workflow', ...jobTools, ...(mode === 'shared' ? ['pwsh'] : [])];
  const entry = program ? ['headless', '--profile', profile, ...grants.flatMap(name => ['--allow-tool', name])]
    : ['--import', guard, cli, '--profile', 'headless', '--patch', patch];
  const executable = program ?? process.execPath;
  const args = [...entry,
    '--permission-mode', 'read-only', '--approval-policy', 'never', '--json', '--', task];
  const started = performance.now();
  const result = await exec(meter || executable, meter ? [executable, ...args] : args,
    { cwd: workspace, env, timeout, maxBuffer: 4 * 1024 * 1024 }).catch(error => {
    if (run.error || !stalled || !error.killed || error.code !== null) throw run.error ?? error;
    return { stdout: error.stdout, watchdogTriggered: true };
  });
  if (run.error) throw run.error;
  const elapsedMs = performance.now() - started;
  const stream = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  if (stalled) {
    assert.equal(result.watchdogTriggered, true);
    assert.equal(run.rootRequests, cases.stalled.requests);
    assert.equal(run.childRequests, 1);
    assert.equal(stream.some(item => item.type === 'final'), false);
    const { events } = await history(data, stream[0].sessionId);
    const end = events.findLast(event => event.type === 'turn/end');
    assert.equal(end.data.reason.kind, 'completed');
    const relevant = events.filter(event => /^(tool-workflow\/|job\/|turn\/end$)/.test(event.type));
    assert.deepEqual(relevant.map(event => event.type), [
      'tool-workflow/run-start', 'job/registered', 'tool-workflow/agent-start', 'turn/end',
    ]);
    return { mode, watchdogMs: timeout, rootRequests: run.rootRequests, childRequests: run.childRequests,
      rootTurnCompleted: true, finalRecordEmitted: false, lifecycle: relevant.map(({ type, seq }) => ({ type, seq })),
      elapsedMs, schemas: run.schemas };
  }
  const final = stream.at(-1);
  assert.equal(final.reason.kind, 'completed');
  assert.equal(run.childRequests, 1);
  const expected = cases[mode];
  assert.equal(run.rootRequests, expected.requests);
  assert.equal(Boolean(run.childCancelled), mode === 'kill' || Boolean(program && expected.cause === 'teardown'));

  const { events } = await history(data, final.sessionId);
  const recorded = events.filter(event => event.type.startsWith('tool-workflow/'));
  // The locked runner can finish owner disposal without reporting a member-end event.
  const forced = !program && expected.cause === 'teardown';
  assert.deepEqual(recorded.map(event => event.type), ['tool-workflow/run-start', 'tool-workflow/agent-start',
    ...(!forced ? ['tool-workflow/agent-end'] : []), 'tool-workflow/run-end']);
  assert.ok(recorded.every(event => event.data.runId === recorded[0].data.runId));
  assert.equal(recorded[0].data.name, 'background-fixture');
  if (!forced) assert.equal(recorded[2].data.outcome, expected.stop);
  assert.equal(recorded.at(-1).data.stopReason, expected.stop);
  const child = await history(data, recorded[1].data.childId);
  assert.equal(child.header.parentSession, final.sessionId);
  const childEndReason = child.events.findLast(event => event.type === 'turn/end')?.data.reason.kind;
  assert.equal(childEndReason, run.childCancelled ? 'aborted' : 'completed');
  const turnEnd = events.findLast(event => event.type === 'turn/end');
  if (mode === 'foreground') {
    assert.ok(recorded.at(-1).seq < turnEnd.seq);
    assert.ok(events.every(event => !event.type.startsWith('job/')));
    return { mode, rootRequests: run.rootRequests, childRequests: run.childRequests, elapsedMs,
      workflowOrder: recorded.map(event => [event.type, event.seq]), turnEndSeq: turnEnd.seq,
      childEndReason, childHistoryReadBack: true, collectedResult: run.output, schemas: run.schemas };
  }
  const lifecycle = events.filter(event => event.data?.jobId === run.id);
  assert.deepEqual(lifecycle.map(event => event.type), ['job/registered', 'job/settled']);
  assert.equal(lifecycle[0].seq, recorded[0].seq + 1);
  assert.equal(lifecycle[0].data.kind, 'workflow');
  assert.equal(lifecycle[0].data.owner, final.sessionId);
  assert.deepEqual(lifecycle[0].data.toolCall, { callId: workflowCall, rootCallId: workflowCall });
  assert.equal(lifecycle[1].data.status, expected.status);
  assert.equal(lifecycle[1].data.cause, expected.cause);
  assert.ok(lifecycle[1].seq > recorded.at(-1).seq);
  const launchReply = events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === workflowCall);
  assert.ok(launchReply && lifecycle[0].seq < launchReply.seq && launchReply.seq < lifecycle[1].seq);
  assert.equal(lifecycle[1].seq > turnEnd.seq, expected.cause === 'teardown');
  const notices = events.filter(event => event.type === 'user/message' && event.data.source.kind === 'tool-jobs');
  assert.equal(notices.length, mode === 'notify' ? 1 : 0);
  if (mode === 'notify') assert.ok(lifecycle[1].seq < notices[0].seq && notices[0].seq < turnEnd.seq);
  if (mode === 'shared') {
    const shell = events.filter(event => event.data?.jobId === run.shellId);
    assert.deepEqual(shell.map(event => event.type), ['job/registered', 'job/settled']);
    assert.equal(shell[0].data.owner, final.sessionId);
    assert.equal(shell[1].data.cause, 'teardown');
  }
  const memory = measure && result.stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (measure) assert.ok(memory, result.stderr);
  return { mode, rootRequests: run.rootRequests, childRequests: run.childRequests, elapsedMs,
    workflowOrder: recorded.map(event => [event.type, event.seq]), jobOrder: lifecycle.map(event => [event.type, event.seq]),
    turnEndSeq: turnEnd.seq, jobStatus: expected.status, jobCause: expected.cause,
    childSocketCancelled: Boolean(run.childCancelled), childEndReason, childHistoryReadBack: true, notices: notices.length,
    sharedRegistry: mode === 'shared', ...(run.output && { collectedResult: run.output }), schemas: run.schemas,
    ...(memory && { processTree: JSON.parse(memory.slice('DSHR_PROCESS_TREE '.length)) }) };
}

try {
  const observed = [];
  const rust = [];
  const samples = [];
  const compare = (expected, result) => {
    const byName = tools => tools.toSorted((left, right) => left.name.localeCompare(right.name));
    assert.deepEqual(byName(result.schemas), byName(expected.schemas));
    assert.equal(result.collectedResult, expected.collectedResult);
  };
  const program = candidate && resolve(candidate);
  const trials = Number(process.env.DSHR_TEST_WORKFLOW_BACKGROUND_TRIALS ?? 0);
  assert.ok(Number.isSafeInteger(trials) && trials >= 0 && (!trials || program));
  const selected = process.env.DSHR_TEST_WORKFLOW_BACKGROUND_CASES?.split(',') ?? Object.keys(cases).filter(mode => mode !== 'stalled');
  assert.ok(selected.length && selected.every(mode => Object.hasOwn(cases, mode)));
  for (const mode of selected) {
    const expected = await verify(mode);
    if (program) {
      const result = await verify(mode, program);
      compare(expected, result);
      rust.push(result);
    }
    observed.push(expected);
  }
  for (let index = -2; trials && index < trials; index++) {
    const pair = {};
    for (const engine of index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official']) {
      pair[engine] = await verify('collect', engine === 'rust' ? program : undefined, true);
    }
    compare(pair.official, pair.rust);
    if (index >= 0) samples.push(Object.fromEntries(Object.entries(pair).map(([name, { elapsedMs, processTree }]) =>
      [name, { elapsedMs, processTree }])));
  }
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', loopbackOnly: true,
    originalPersistenceReadBack: true, observed, ...(trials && { trials, warmups: 2, samples }), ...(program && { rust,
      cliSha256: createHash('sha256').update(await readFile(program)).digest('hex') }) }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
