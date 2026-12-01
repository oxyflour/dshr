import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chunks, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const trials = Number(process.argv[5] ?? 0);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-tool-workflow', 'dsh-workflow-ptc', 'dsh-ptc-runtime-node']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const root = await privateShellRoot(join(tmpdir(), 'dshr-workflow-headless-'));
const key = 'synthetic-workflow-headless-key';
const parentPrompt = 'Run the isolated foreground workflow fixture.';
const resumePrompt = 'Continue the completed workflow fixture without tools.';
const childPrompts = ['Return the first isolated child response.', 'Return the second isolated child response.'];
const stallPrompt = 'Wait for cancellation in an isolated workflow child.';
const callId = 'fixture_workflow_call';
const tag = 'fixture-parallel';
const marker = 'workflow fixture result accepted';
const meter = process.env.DSHR_PROCESS_TREE_EXE;
const testStructured = process.env.DSHR_TEST_WORKFLOW_STRUCTURED === '1';
const structuredTool = 'structured_output';
const structuredMode = mode => mode.startsWith('structured');
const cancelMode = mode => mode.endsWith('cancel');
const outputSchemas = [
  { type: 'object', properties: { zeta: { type: 'integer' }, alpha: { type: 'array', items: {
    oneOf: [{ type: 'string', const: 'first' }, { type: 'boolean', const: true }],
  } } }, required: ['zeta', 'alpha'], additionalProperties: false },
  { type: 'object', properties: { title: { type: 'string', enum: ['second'] }, complete: { type: 'boolean' } },
    required: ['title', 'complete'], additionalProperties: false },
];
const outputValues = [{ zeta: 42, alpha: ['first', true] }, { title: 'second', complete: true }];
const badOutput = 'struct-fixture-invalid';
const sendOutput = index => ({ name: structuredTool, id: `struct-fixture-valid-${index}`, args: outputValues[index] });
const skippedRead = { name: 'read', id: 'struct-fixture-after-output', args: { file_path: 'fixture.txt' } };

function callFor(mode) {
  const child = (prompt, index) => structuredMode(mode)
    ? `agent(${JSON.stringify(prompt)}, {schema: ${JSON.stringify(outputSchemas[index])}})`
    : `agent(${JSON.stringify(prompt)})`;
  const script = cancelMode(mode) ? `return await ${child(stallPrompt, 0)};`
    : mode === 'arithmetic' ? 'return {total: 17 + 25};'
    : mode === 'structured-missing' ? `return {total: 42, result: await ${child(childPrompts[0], 0)}};`
    : `const results = await parallel([${childPrompts.map((prompt, index) => `() => ${child(prompt, index)}`).join(', ')}]);
       return {total: 17 + 25, results};`;
  return { name: 'workflow', id: callId, args: {
    meta: { name: tag, description: 'Run an isolated workflow and return JSON.' }, script,
  } };
}

function structuredAnswer(input, blocks, prompt, run, attempt) {
  const index = prompt === stallPrompt ? 0 : childPrompts.indexOf(prompt);
  const declaration = input.tools.find(tool => tool.name === structuredTool);
  assert.ok(declaration, 'structured child is missing its output tool');
  assert.deepEqual(declaration.input_schema, outputSchemas[index]);
  assert.match(JSON.stringify(input.system ?? ''), /only the tool call counts as your result/);
  run.childSchemas.set(index, declaration);
  if (run.mode === 'structured-missing') return messagesAnswer(input, 'text', undefined, false, prompt);
  const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
    content: message.content.filter(block => block.type !== 'tool_result'),
  })) };
  if (index === 0 && attempt === 0) {
    return messagesAnswer(filtered, [{ name: structuredTool, id: badOutput, args: { zeta: 'invalid', alpha: [] } }], undefined, false, prompt);
  }
  assert.equal(attempt, index === 0 ? 1 : 0);
  if (index === 0) {
    assert.equal(blocks.find(block => block.type === 'tool_result' && block.tool_use_id === badOutput)?.is_error, true);
  }
  return messagesAnswer(filtered, index === 0 ? [sendOutput(index), skippedRead] : [sendOutput(index)], undefined, false, prompt);
}

let active;
const server = createServer(async (request, response) => {
  const run = active;
  try {
    assert.equal(request.url, '/workflow/v1/messages');
    assert.equal(request.headers['x-api-key'], key);
    const body = [];
    for await (const part of request) body.push(part);
    const input = JSON.parse(Buffer.concat(body));
    const blocks = input.messages.flatMap(message => message.content);
    const prompts = blocks.filter(block => block.type === 'text').map(block => block.text);
    const childPrompt = [...childPrompts, stallPrompt].find(prompt => prompts.includes(prompt));
    let answer;
    if (childPrompt) {
      const attempt = run.childRequests.get(childPrompt) ?? 0;
      run.childRequests.set(childPrompt, attempt + 1);
      if (!structuredMode(run.mode)) assert.equal(attempt, 0, 'child called the model twice');
      run.children.add(childPrompt);
      if (!run.official) assert.deepEqual((input.tools ?? []).map(tool => tool.name)
        .filter(name => name !== 'count_chars').sort(), structuredMode(run.mode) ? ['read', structuredTool] : ['read']);
      if (childPrompt === stallPrompt) {
        if (structuredMode(run.mode)) assert.deepEqual(input.tools.find(tool => tool.name === structuredTool)?.input_schema, outputSchemas[0]);
        await once(response, 'close');
        run.childCancelled = true;
        return;
      }
      if (run.mode === 'capacity') await delay(350);
      answer = structuredMode(run.mode) ? structuredAnswer(input, blocks, childPrompt, run, attempt)
        : messagesAnswer(input, 'text', undefined, false, childPrompt);
    } else {
      const resume = run.mode === 'resume';
      const prompt = resume ? resumePrompt : parentPrompt;
      assert.ok(prompts.includes(prompt));
      const schemas = (input.tools ?? []).filter(tool => tool.name === 'workflow');
      assert.equal(schemas.length, 1);
      assert.equal(schemas[0].input_schema.properties.run_in_background, undefined);
      if (run.rootRequests++ === 0 && !resume) {
        run.schema = schemas[0];
        answer = messagesAnswer(input, [callFor(run.mode)], undefined, false, prompt);
      } else {
        if (!resume) {
          const results = blocks.filter(block => block.type === 'tool_result' && block.tool_use_id === callId);
          assert.equal(results.length, 1);
          const [result] = results;
          run.resultText = typeof result.content === 'string' ? result.content : result.content.map(block => block.text).join('');
          if (run.mode === 'capacity') {
            assert.equal(result.is_error, true, run.resultText);
            assert.match(run.resultText, /child limit reached/);
          } else {
            assert.notEqual(result.is_error, true, run.resultText);
            assert.ok(run.resultText.includes('42'), run.resultText);
            if (run.mode === 'parallel') assert.equal(run.resultText.split(chunks.join('')).length - 1,
              childPrompts.length, JSON.stringify({ official: run.official, result: run.resultText }));
          }
        }
        answer = messagesAnswer(input, 'text', undefined, false, prompt)
          .replace(JSON.stringify(chunks[0]), JSON.stringify(marker)).replace(JSON.stringify(chunks[1]), '""');
      }
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    run.error ??= error;
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;
const inheritedEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));

async function configuration(name, maxActiveSubagents) {
  const base = join(root, name), workspace = join(base, 'workspace'), home = join(base, 'home'), data = join(base, 'sessions');
  const patch = join(base, 'patch.yml'), profile = join(base, 'profile.json');
  await mkdir(workspace, { recursive: true });
  await writeFile(join(workspace, 'fixture.txt'), 'isolated workspace content\n');
  await writeFile(patch, JSON.stringify([
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { baseURL: `http://127.0.0.1:${port}/workflow`, reasoningEffort: 'off' } },
    { id: 'tool-workflow', config: { enableRunInBackground: false } },
    ...(maxActiveSubagents ? [{ id: 'subagent', config: { maxActiveSubagents } }] : []),
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-retry', disabled: true }, { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const env = { ...inheritedEnv, DSH_HOME: home, DSH_AGENTS_HOME: join(base, 'agents'),
    DEEPSEEK_API_KEY: key, DSHR_FIXTURE_PORT: String(port), DSH_TELEMETRY_DISABLED: '1' };
  return { workspace, data, patch, profile, env };
}

async function run(engine, config, mode, { resume, measured = false, permission = 'workspace-write' } = {}) {
  const official = engine === 'official';
  active = { official, mode, rootRequests: 0, children: new Set(), childRequests: new Map(), childSchemas: new Map() };
  const entry = official ? ['--import', guard, stock, '--profile', 'headless', '--patch', config.patch]
    : ['headless', '--profile', config.profile, '--allow-tool', 'workflow', '--allow-tool', 'read'];
  const args = [...entry, '--permission-mode', permission, '--approval-policy', 'never',
    ...(resume ? ['--session-id', resume] : []), ...(cancelMode(mode) ? ['--cancel-after-ms', '5500'] : []),
    '--json', '--', mode === 'resume' ? resumePrompt : parentPrompt];
  const executable = official ? process.execPath : cli;
  const measure = measured && meter;
  const started = performance.now();
  const result = await exec(measure || executable, measure ? [executable, ...args] : args,
    { cwd: config.workspace, env: config.env, timeout: 35_000, maxBuffer: 4 * 1024 * 1024 })
    .catch(error => ({ ...error, failed: true }));
  const elapsedMs = performance.now() - started;
  if (active.error) throw active.error;
  assert.equal(result.failed === true, cancelMode(mode), result.stderr);
  const rows = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  const final = rows.at(-1);
  assert.equal(final.reason?.kind, cancelMode(mode) ? 'aborted' : 'completed', JSON.stringify(rows));
  if (!cancelMode(mode)) assert.equal(final.text, marker);
  assert.equal(active.rootRequests, mode === 'resume' || cancelMode(mode) ? 1 : 2);
  const line = result.stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (measure) assert.ok(line, result.stderr);
  const processTree = line && JSON.parse(line.slice('DSHR_PROCESS_TREE '.length));
  return { ...active, id: rows[0].sessionId, elapsedMs, ...(processTree && { processTree }) };
}

function history(config, id) {
  return withDshHistory(install, config.data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return { header: handle.header, events: (await handle.read()).events }; }
    finally { await handle.close(); }
  });
}

const started = 'tool-workflow/agent-start', ended = 'tool-workflow/agent-end';
const records = events => events.filter(event => event.type.startsWith('tool-workflow/'));
async function verify(config, result, mode) {
  const { events } = await history(config, result.id);
  const recorded = records(events);
  assert.equal(recorded[0].type, 'tool-workflow/run-start');
  assert.equal(recorded[0].data.name, tag);
  assert.equal(recorded.at(-1).type, 'tool-workflow/run-end');
  assert.equal(recorded.at(-1).data.stopReason, cancelMode(mode) ? 'cancelled' : mode === 'capacity' ? 'error' : 'completed');
  assert.ok(recorded.every(event => event.data.runId === recorded[0].data.runId));
  const starts = recorded.filter(event => event.type === started);
  const ends = recorded.filter(event => event.type === ended);
  assert.deepEqual(starts.map(event => event.data.seq).sort(), ends.map(event => event.data.seq).sort());
  if (mode === 'capacity') assert.ok(starts.length <= 1);
  else assert.equal(starts.length, mode === 'parallel' || mode === 'structured' ? 2
    : cancelMode(mode) || mode === 'structured-missing' ? 1 : 0);
  if (!result.official) for (const event of starts) {
    const child = await history(config, event.data.childId);
    assert.equal(child.header.parentSession, result.id);
    assert.equal(child.header.origin, 'subagent');
    assert.ok(child.events.some(event => event.type === 'approval/policy' && event.data.policy === 'never'));
    const inheritedMode = events.findLast(event => event.type === 'sandbox/mode').data.mode;
    assert.ok(child.events.some(event => event.type === 'sandbox/mode' && event.data.source === 'delegation'
      && event.data.mode === inheritedMode));
    if (mode !== 'capacity') assert.equal(child.events.findLast(event => event.type === 'turn/end').data.reason.kind,
      cancelMode(mode) ? 'aborted' : 'completed');
  }
  if (mode === 'parallel' || mode === 'structured') assert.ok(ends.every(event => event.data.outcome === 'completed'), JSON.stringify(recorded));
  if (mode === 'structured-missing') assert.equal(ends[0].data.outcome, 'failed');
  return events;
}

async function verifyStructured(config, run) {
  assert.deepEqual(childPrompts.map(prompt => run.childRequests.get(prompt)), [2, 1]);
  const events = await verify(config, run, 'structured');
  const expected = new Set(outputValues.map((_, index) => sendOutput(index).id));
  for (const { data } of events.filter(event => event.type === started)) {
    const child = await history(config, data.childId);
    const results = new Map(child.events.filter(event => event.type === 'tool/result')
      .map(({ data }) => [data.message.toolCallId, data]));
    const success = [...expected].find(id => results.has(id));
    assert.ok(success);
    expected.delete(success);
    assert.equal(results.get(success).message.isError, false);
    assert.deepEqual(results.get(success).message.content, [{ type: 'text', text: 'Structured output recorded.' }]);
    if (success === sendOutput(0).id) {
      assert.equal(results.get(badOutput).error.code, 'INVALID_ARGS');
      const skipped = results.get(skippedRead.id);
      assert.equal(skipped.message.isError, true);
      assert.match(JSON.stringify(skipped.message.content), /structured output already recorded.*not executed/);
    }
    assert.equal(child.events.findLast(event => event.type === 'turn/end').data.reason.kind, 'completed');
  }
  assert.equal(expected.size, 0);
  return events;
}

try {
  const rustConfig = await configuration('rust'), dshConfig = await configuration('official');
  const reference = await run('official', dshConfig, 'parallel');
  const candidate = await run('rust', rustConfig, 'parallel');
  assert.deepEqual(candidate.schema, reference.schema);
  assert.equal(candidate.resultText, reference.resultText);
  assert.deepEqual(candidate.children, new Set(childPrompts));
  await verify(dshConfig, reference, 'parallel');
  const initial = await verify(rustConfig, candidate, 'parallel');
  await run('official', rustConfig, 'resume', { resume: candidate.id });
  const resumed = await history(rustConfig, candidate.id);
  assert.deepEqual(resumed.events.slice(0, initial.length), initial);

  const readOnlyConfig = await configuration('read-only');
  const readOnly = await run('rust', readOnlyConfig, 'arithmetic', { permission: 'read-only' });
  await verify(readOnlyConfig, readOnly, 'arithmetic');
  const limitedConfig = await configuration('capacity', 1);
  const limited = await run('rust', limitedConfig, 'capacity');
  assert.ok(limited.children.size <= 1);
  await verify(limitedConfig, limited, 'capacity');
  const cancelConfig = await configuration('cancel');
  const cancelled = await run('rust', cancelConfig, 'cancel');
  assert.deepEqual(cancelled.children, new Set([stallPrompt]));
  assert.equal(cancelled.childCancelled, true);
  await verify(cancelConfig, cancelled, 'cancel');

  const script = join(root, 'ungranted.json');
  const call = callFor('arithmetic');
  await writeFile(script, JSON.stringify([{ calls: [{ name: call.name, arguments: call.args }] }, { text: ['Finished.'] }]));
  const denied = await exec(cli, ['headless', '--profile', rustConfig.profile, '--script', script,
    '--permission-mode', 'read-only', '--json', '--', parentPrompt], {
    cwd: rustConfig.workspace, env: { ...rustConfig.env, DSHR_BENCH_IPC: '1' }, timeout: 10000,
  });
  const deniedRows = denied.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(deniedRows.find(row => row.type === 'tool_result').error.code, 'TOOL_NOT_FOUND');
  assert.doesNotMatch(denied.stderr, /DSHR_NODE_IPC/);
  assert.deepEqual(records((await history(rustConfig, deniedRows[0].sessionId)).events), []);

  const benchmarkMode = testStructured ? 'structured' : 'parallel';
  let benchmarkReference = reference;
  if (testStructured) {
    benchmarkReference = await run('official', dshConfig, 'structured');
    const structured = await run('rust', rustConfig, 'structured');
    assert.deepEqual(structured.childSchemas, benchmarkReference.childSchemas);
    assert.equal(structured.resultText, benchmarkReference.resultText);
    assert.match(structured.resultText, /"zeta"[\s\S]*"alpha"[\s\S]*"title"[\s\S]*"complete"/);
    await verifyStructured(dshConfig, benchmarkReference);
    const parentPrefix = await verifyStructured(rustConfig, structured);
    await run('official', rustConfig, 'resume', { resume: structured.id });
    assert.deepEqual((await history(rustConfig, structured.id)).events.slice(0, parentPrefix.length), parentPrefix);

    const missedStock = await run('official', dshConfig, 'structured-missing', { permission: 'read-only' });
    const missedRust = await run('rust', rustConfig, 'structured-missing', { permission: 'read-only' });
    assert.equal(missedRust.resultText, missedStock.resultText);
    assert.match(missedRust.resultText, /"result"\s*:\s*null/);
    await verify(dshConfig, missedStock, 'structured-missing');
    await verify(rustConfig, missedRust, 'structured-missing');
    const halted = await run('rust', cancelConfig, 'structured-cancel');
    assert.equal(halted.childCancelled, true);
    await verify(cancelConfig, halted, 'structured-cancel');
  }

  const samples = [];
  for (let index = -2; trials && index < trials; index++) {
    const sample = {};
    for (const engine of index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official']) {
      const config = engine === 'official' ? dshConfig : rustConfig;
      const result = await run(engine, config, benchmarkMode, { measured: true });
      assert.equal(result.resultText, benchmarkReference.resultText);
      if (testStructured) await verifyStructured(config, result);
      else await verify(config, result, benchmarkMode);
      const { elapsedMs, processTree } = result;
      sample[engine] = { elapsedMs, ...(processTree && { processTree }) };
    }
    if (index >= 0) samples.push(sample);
  }
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    exactOriginalToolSchemaAndResult: true, rustOwnedParallelChildren: true, readOnlyWorkflowCompleted: true,
    cancellationStopsChildAndCommitsRunEnd: true, configuredChildCapacityEnforced: true,
    ungrantedToolDeniedWithoutNode: true, officialResumedRustHistory: true,
    ...(testStructured && { structuredSchemasAndValuesMatch: true, invalidArgumentsRetried: true,
      terminalBlocksLaterTools: true, missingCaptureReturnsNull: true, structuredCancellation: true,
      officialResumedStructuredHistory: true }),
    ...(trials && { trials, warmups: 2, samples }),
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
