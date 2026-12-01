import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { chunks, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const trials = Number(process.argv[5] ?? 0);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const fixture = process.argv[6] ?? 'team';
assert.ok(['team', 'files', 'files-stock', 'file-surface', 'file-startup-ab'].includes(fixture));
const fileFixture = fixture !== 'team';
const fileTools = ['edit', 'read', 'write'];
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-tool-executor-ptc', 'dsh-ptc-runtime-node',
  fileFixture ? 'dsh-tool-fs' : 'dsh-tool-agent-team']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const root = await privateShellRoot(join(tmpdir(), 'dshr-ptc-headless-'));
const callId = 'fixture_ptc_main';
const prompt = 'Run the isolated program fixture.';
const key = 'synthetic-ptc-fixture-key';
const meter = process.env.DSHR_PROCESS_TREE_EXE;
const measureStartup = process.env.DSHR_BENCH_PTC_STARTUP === '1';
const scripts = {
  nested: `await tools.team_task_create({subject: 'PTC fixture', description: 'Isolated board'});
    await tools.team_task_update({ task_id: 'task-1', expected_revision: 1, action: 'claim' });
    const item = await tools.team_task_get({ task_id: 'task-1' });
    const board = await tools.team_task_list({});
    return { value: 17 + 25, subject: item.subject, revision: item.revision, count: board.tasks.length };`,
  limited: `const board = await tools.team_task_list({});
    return { count: board.tasks.length, canCreate: typeof tools.team_task_create === 'function' };`,
  denied: `await tools.team_task_create({subject: 'Unexpected', description: 'Must not be written'});`,
  cancel: `await tools.team_task_list({}); await new Promise(resolve => setTimeout(resolve, 15000));`,
};
scripts['file-nested'] = "const [seed, second] = await Promise.all([tools.read({file_path: 'seed.txt'}), tools.read({file_path: 'second.txt'})]);"
  + "const written = await tools.write({file_path: 'created.txt', content: 'fresh\\n'});"
  + "const edited = await tools.edit({file_path: 'seed.txt', old_string: 'alpha', new_string: 'updated'});"
  + "const after = await tools.read({file_path: 'seed.txt'});"
  + "const project = ({path, ...value}) => ({file: path.replaceAll('\\\\', '/').split('/').at(-1), ...value});"
  + "return {seed: project(seed), second: project(second), written: project(written), edited: project(edited), after: project(after)};";
scripts['file-read-only'] = "await tools.read({file_path: 'seed.txt'});"
  + "try { await tools.write({file_path: 'created.txt', content: 'blocked'}); } catch (error) { return String(error.message); }";
scripts['file-unobserved'] = "try { await tools.edit({file_path: 'seed.txt', old_string: 'alpha', new_string: 'blocked'}); }"
  + "catch (error) { return String(error.message); }";
scripts['file-escalation'] = "try { await tools.write({file_path: 'created.txt', content: 'blocked',"
  + " sandbox_permissions: 'workspace-write', justification: 'Test wider operation'}); } catch (error) { return String(error.message); }";
scripts['file-limited'] = "const value = await tools.read({file_path: 'second.txt'});"
  + "return {file: value.lines[0].text, write: typeof tools.write, edit: typeof tools.edit};";
scripts['file-cancel'] = "await tools.read({file_path: 'seed.txt'});"
  + "await new Promise(resolve => setTimeout(resolve, 15000)); await tools.write({file_path: 'created.txt', content: 'late'});";

let active;
const server = createServer(async (request, response) => {
  const run = active;
  run.firstRequestMs ??= performance.now() - run.started;
  try {
    assert.equal(request.url, '/ptc/v1/messages');
    assert.equal(request.headers['x-api-key'], key);
    const parts = [];
    for await (const part of request) parts.push(part);
    const input = JSON.parse(Buffer.concat(parts));
    assert.deepEqual(input.tools?.map(tool => tool.name), ['run_code']);
    run.schema ??= input.tools[0];
    assert.deepEqual(input.tools[0], run.schema);
    run.system ??= input.system;
    const sdk = JSON.stringify(input.system ?? '');
    assert.match(sdk, /only tool you can call directly/);
    if (!run.official && run.mode === 'nested') assert.match(sdk, /team_task_create/);
    const first = run.requests++ === 0;
    let answer = 'text';
    if (first && !['resume', 'surface'].includes(run.mode)) {
      answer = [{ name: 'run_code', id: callId, args: { code: scripts[run.mode], description: 'Run isolated fixture program',
        ...(run.mode === 'denied' && { sandbox_permissions: 'workspace-write', justification: 'Fixture approval denied' }),
      } }];
    } else if (!['resume', 'surface'].includes(run.mode)) {
      const outputs = input.messages.flatMap(message => message.content)
        .filter(block => block.type === 'tool_result' && block.tool_use_id === callId);
      assert.equal(outputs.length, 1);
      const [{ is_error, content }] = outputs;
      run.result = { error: is_error === true,
        text: typeof content === 'string' ? content : content.map(block => block.text).join('') };
    }
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(filtered, answer, undefined, false, prompt));
  } catch (error) {
    run.failure ??= error;
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;
const baseEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));

async function configure(label, { readLimit } = {}) {
  const base = join(root, label), workspace = join(base, 'workspace'), home = join(base, 'home'), data = join(base, 'sessions');
  const temp = join(base, 'temp');
  const patch = join(base, 'patch.yml'), profile = join(base, 'profile.json');
  await Promise.all([mkdir(workspace, { recursive: true }), mkdir(temp, { recursive: true })]);
  await writeFile(patch, JSON.stringify([
    ...(fileFixture ? [
      { id: 'tool-fs', config: { read: true, write: true, edit: true, readImage: false, applyPatch: false,
        ...(readLimit !== undefined && { readLimit }) } },
      { id: 'fs-observation-policy', disabled: false },
    ] : [{ id: 'agent-team', config: { defaultEnabled: true } }]),
    { id: 'tool-executor-native', disabled: true }, { id: 'tool-executor-ptc', disabled: false },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { baseURL: `http://127.0.0.1:${port}/ptc`, reasoningEffort: 'off' } },
    ...['session-title-llm', 'agent-instructions', 'llm-retry'].map(id => ({ id, disabled: true })),
    { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const env = { ...baseEnv, TEMP: temp, TMP: temp, DSH_HOME: home, DSH_AGENTS_HOME: join(base, 'agents'),
    DEEPSEEK_API_KEY: key, DSHR_FIXTURE_PORT: String(port), DSH_TELEMETRY_DISABLED: '1' };
  return { workspace, data, patch, profile, env };
}

async function run(engine, config, mode, { resume, measured = false, grants, startup } = {}) {
  const official = engine === 'official';
  const cancelled = mode === 'cancel' || mode === 'file-cancel';
  const readOnly = ['denied', 'limited', 'file-read-only', 'file-escalation', 'file-limited'].includes(mode);
  const grant = grants ?? (fileFixture ? (mode === 'file-limited' ? ['read'] : ['read', 'write', 'edit'])
    : mode === 'limited' || mode === 'cancel' ? ['team_task_list']
      : ['team_task_create', 'team_task_get', 'team_task_list', 'team_task_update']);
  if (fileFixture && !resume) {
    await writeFile(join(config.workspace, 'seed.txt'), 'alpha\nbeta\n');
    await writeFile(join(config.workspace, 'second.txt'), 'other\n');
    await rm(join(config.workspace, 'created.txt'), { force: true });
  }
  active = { official, mode, requests: 0 };
  const args = official ? ['--import', guard, stock, '--profile', 'headless', '--patch', config.patch]
    : ['headless', '--profile', config.profile, ...['run_code', ...grant].flatMap(name => ['--allow-tool', name])];
  if (!official && (startup || measureStartup)) args.push('--ptc-startup', startup ?? 'eager');
  args.push('--permission-mode', readOnly ? 'read-only' : 'workspace-write',
    '--approval-policy', 'never', ...(resume ? ['--session-id', resume] : []),
    ...(cancelled ? ['--cancel-after-ms', '5500'] : []), '--json', '--', prompt);
  const executable = official ? process.execPath : cli;
  const started = active.started = performance.now();
  const measure = measured && meter;
  const result = await exec(measure || executable, measure ? [executable, ...args] : args,
    { cwd: config.workspace, env: { ...config.env, DSHR_BENCH_IPC: '1',
      ...(!official && measureStartup && { DSHR_BENCH_PTC_STARTUP: '1' }) },
    timeout: 35_000, maxBuffer: 4 * 1024 * 1024 })
    .catch(error => ({ ...error, failed: true }));
  const elapsedMs = performance.now() - started;
  if (active.failure) throw active.failure;
  assert.equal(result.failed === true, cancelled, result.stderr);
  const rows = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(rows.at(-1).reason?.kind, cancelled ? 'aborted' : 'completed', result.stdout);
  if (!cancelled) assert.equal(rows.at(-1).text, chunks.join(''));
  assert.equal(active.requests, ['resume', 'surface'].includes(mode) || cancelled ? 1 : 2);
  const line = result.stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  const ipc = result.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC '))
    .map(line => JSON.parse(line.slice('DSHR_NODE_IPC '.length)));
  let startupPhases;
  if (!official && measureStartup && measured) {
    const metric = prefix => {
      const line = result.stderr.split(/\r?\n/).find(line => line.startsWith(prefix));
      assert.ok(line, result.stderr);
      return JSON.parse(line.slice(prefix.length));
    };
    const open = metric('DSHR_PTC_OPEN ');
    const { totalMs: describeMs } = metric('DSHR_PTC_DESCRIBE ');
    startupPhases = { openMs: open.totalMs, workerConnectMs: open.connectMs, describeMs, node: open.node };
    assert.ok([startupPhases.openMs, startupPhases.workerConnectMs, describeMs, ...Object.values(open.node)]
      .every(value => Number.isFinite(value) && value >= 0));
  }
  if (measure) assert.ok(line, result.stderr);
  return { id: rows[0].sessionId, ...active, elapsedMs, ipc, ...(startupPhases && { startup: startupPhases }),
    ...(line && { processTree: JSON.parse(line.slice('DSHR_PROCESS_TREE '.length)) }) };
}

const history = (config, id) => withDshHistory(install, config.data, 'zstd', async store => {
  const handle = await store.open(id, 'read');
  try { return (await handle.read()).events; } finally { await handle.close(); }
});

function dispatches(events) {
  const starts = events.filter(event => event.type === 'tool/ptc-dispatch-start');
  const results = events.filter(event => event.type === 'tool/ptc-dispatch');
  assert.equal(results.length, starts.length);
  for (const { data, seq } of starts) {
    assert.equal(data.rootCallId, callId);
    assert.equal(data.parentCallId, callId);
    const closed = results.find(event => event.data.subCallId === data.subCallId);
    assert.ok(closed && closed.seq > seq);
    const { arguments: args, name, rootCallId, parentCallId } = closed.data;
    assert.deepEqual([args, name, rootCallId, parentCallId], [data.arguments, data.name, callId, callId]);
  }
  return starts.map(event => event.data.name);
}

async function checkFiles(config, result, expected) {
  const events = await history(config, result.id);
  assert.deepEqual(dispatches(events), expected);
  return { events, settled: events.filter(event => event.type === 'tool/ptc-dispatch').map(event => event.data) };
}

async function testFiles() {
  const nesting = ['read', 'read', 'write', 'edit', 'read'];
  const configs = { official: await configure('official'), rust: await configure('rust') };
  const reference = await run('official', configs.official, 'file-nested');
  assert.equal(reference.result.error, false, reference.result.text);
  for (const field of ['"file": "seed.txt"', '"text": "alpha"', '"text": "other"',
    '"operation": "create"', '"before": "alpha', '"after": "updated', '"text": "updated"']) {
    assert.ok(reference.result.text.includes(field), reference.result.text);
  }
  const success = async (config, result) => {
    const evidence = await checkFiles(config, result, nesting);
    assert.ok(evidence.settled.every(event => event.isError === false));
    assert.equal(await readFile(join(config.workspace, 'seed.txt'), 'utf8'), 'updated\nbeta\n');
    assert.equal(await readFile(join(config.workspace, 'created.txt'), 'utf8'), 'fresh\n');
    return evidence;
  };
  await success(configs.official, reference);
  const rejectFileOperations = async engine => {
    const config = configs[engine];
    for (const [mode, tools, code] of [
      ['file-read-only', ['read', 'write'], 'FS_SANDBOX_DENIED'],
      ['file-unobserved', ['edit'], 'FS_NOT_OBSERVED'],
    ]) {
      const result = await run(engine, config, mode);
      assert.equal(result.result.error, false, result.result.text);
      const { settled } = await checkFiles(config, result, tools);
      assert.equal(settled.at(-1).isError, true);
      assert.equal(settled.at(-1).error.code, code, JSON.stringify(settled.at(-1)));
      await assert.rejects(readFile(join(config.workspace, 'created.txt')), { code: 'ENOENT' });
      assert.equal(await readFile(join(config.workspace, 'seed.txt'), 'utf8'), 'alpha\nbeta\n');
    }
  };
  await rejectFileOperations('official');
  if (fixture === 'files-stock') {
    await writeFile(report, JSON.stringify({ version, result: reference.result, stockBehavior: true }, null, 2) + '\n');
    return;
  }

  const candidate = await run('rust', configs.rust, 'file-nested');
  assert.deepEqual(candidate.schema, reference.schema);
  assert.deepEqual(candidate.result, reference.result);
  const { events: prefix } = await success(configs.rust, candidate);
  await run('official', configs.rust, 'resume', { resume: candidate.id });
  assert.deepEqual((await history(configs.rust, candidate.id)).slice(0, prefix.length), prefix);

  await rejectFileOperations('rust');
  const escalation = await run('rust', configs.rust, 'file-escalation');
  assert.equal(escalation.result.error, false, escalation.result.text);
  const { settled } = await checkFiles(configs.rust, escalation, ['write']);
  assert.equal(settled[0].error.code, 'SANDBOX_ESCALATION_UNAVAILABLE', JSON.stringify(settled[0]));
  await assert.rejects(readFile(join(configs.rust.workspace, 'created.txt')), { code: 'ENOENT' });

  const limited = await run('rust', configs.rust, 'file-limited');
  assert.equal(limited.result.error, false, limited.result.text);
  assert.match(limited.result.text, /"file": "other"/);
  assert.match(limited.result.text, /"write": "undefined"/);
  assert.match(limited.result.text, /"edit": "undefined"/);
  await checkFiles(configs.rust, limited, ['read']);

  const cancelled = await run('rust', configs.rust, 'file-cancel');
  await checkFiles(configs.rust, cancelled, ['read']);
  assert.ok(cancelled.elapsedMs < 12000, 'the nested file program did not stop promptly');
  await assert.rejects(readFile(join(configs.rust.workspace, 'created.txt')), { code: 'ENOENT' });

  const manual = { cwd: configs.rust.workspace, env: configs.rust.env, timeout: 10000 };
  const script = join(root, 'direct-file.json');
  await writeFile(script, JSON.stringify([{ calls: [{ name: 'write',
    arguments: { file_path: 'created.txt', content: 'must stay absent' } }] }, { text: ['Completed.'] }]));
  const bypass = await exec(cli, ['headless', '--profile', configs.rust.profile, '--script', script,
    '--allow-tool', 'run_code', '--allow-tool', 'write', '--permission-mode', 'workspace-write',
    '--json', '--', prompt], manual);
  assert.equal(bypass.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line))
    .find(row => row.type === 'tool_result')?.error?.code, 'TOOL_NOT_FOUND');
  await assert.rejects(readFile(join(configs.rust.workspace, 'created.txt')), { code: 'ENOENT' });

  const samples = [];
  for (let index = -2; trials && index < trials; index++) {
    const sample = {};
    for (const engine of measureStartup ? ['rust'] : index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official']) {
      const result = await run(engine, configs[engine], 'file-nested', { measured: true });
      assert.deepEqual(result.result, reference.result);
      const { events } = await success(configs[engine], result);
      const rootResult = events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === callId);
      const rootCall = events[rootResult.sourceEventSeqs[0]];
      const { elapsedMs, firstRequestMs, processTree, ipc, startup } = result;
      sample[engine] = { elapsedMs, firstRequestMs, rootCallMs: rootResult.time - rootCall.time,
        ...(engine === 'rust' && { workers: ipc.length, ipc }), ...(processTree && { processTree }),
        ...(startup && { startup }) };
    }
    if (index >= 0) samples.push(sample);
  }
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    matchesOriginalSchemaAndStructuredResult: true, orderedDispatchReadback: true, parallelReads: true,
    matchingFileBytes: true, workspaceWriteGuard: true, readOnlyDenied: true, originalResumedRustLog: true,
    limitedSdk: true, escalationDenied: true, directNestedToolDenied: true, cancellation: true,
    trials, warmups: trials ? 2 : 0, ...(measureStartup && { rustStartupDiagnostic: true }), samples }, null, 2) + '\n');
}

async function testTeam() {
  const configs = { official: await configure('official'), rust: await configure('rust') };
  const reference = await run('official', configs.official, 'nested');
  const candidate = await run('rust', configs.rust, 'nested');
  assert.deepEqual(candidate.schema, reference.schema);
  assert.deepEqual(candidate.result, reference.result);
  assert.equal(candidate.result.error, false, candidate.result.text);
  assert.match(candidate.result.text, /PTC fixture/);
  assert.match(candidate.result.text, /"revision": 2/);
  assert.match(candidate.result.text, /42/);
  const wanted = ['team_task_create', 'team_task_update', 'team_task_get', 'team_task_list'];
  assert.deepEqual(dispatches(await history(configs.official, reference.id)), wanted);
  const prefix = await history(configs.rust, candidate.id);
  assert.deepEqual(dispatches(prefix), wanted);
  assert.deepEqual(prefix.filter(event => event.type === 'team/task').map(event => event.data.task.revision), [1, 2]);
  await run('official', configs.rust, 'resume', { resume: candidate.id });
  assert.deepEqual((await history(configs.rust, candidate.id)).slice(0, prefix.length), prefix);

  const limited = await run('rust', configs.rust, 'limited');
  assert.equal(limited.result.error, false, limited.result.text);
  assert.match(limited.result.text, /"canCreate": false/);
  assert.deepEqual(dispatches(await history(configs.rust, limited.id)), ['team_task_list']);
  const denied = await run('rust', configs.rust, 'denied');
  assert.equal(denied.result.error, true, denied.result.text);
  assert.deepEqual(dispatches(await history(configs.rust, denied.id)), []);
  const cancelled = await run('rust', configs.rust, 'cancel');
  assert.deepEqual(dispatches(await history(configs.rust, cancelled.id)), ['team_task_list']);
  assert.ok(cancelled.elapsedMs < 12000, 'the timed program did not stop promptly after cancellation');

  const script = join(root, 'ungranted.json');
  await writeFile(script, JSON.stringify([{ calls: [{ name: 'run_code', arguments: {code: 'return 42;', description: 'Local test'} }] },
    { text: ['Completed.'] }]));
  const deniedCall = await exec(cli, ['headless', '--profile', configs.rust.profile, '--script', script, '--json', '--', prompt],
    { cwd: configs.rust.workspace, env: { ...configs.rust.env, DSHR_BENCH_IPC: '1' }, timeout: 10000 });
  assert.doesNotMatch(deniedCall.stderr, /DSHR_NODE_IPC/);
  assert.equal(deniedCall.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line))
    .find(row => row.type === 'tool_result').error.code, 'TOOL_NOT_FOUND');
  const manual = { cwd: configs.rust.workspace, env: configs.rust.env, timeout: 10000 };
  const resultRow = output => output.trim().split(/\r?\n/).map(line => JSON.parse(line))
    .find(row => row.type === 'tool_result');
  const standalone = await exec(cli, ['headless', '--dsh-install', install, '--data-dir', join(root, 'standalone'),
    '--allow-tool', 'run_code', '--script', script, '--permission-mode', 'read-only', '--json', '--', prompt], manual);
  assert.match(resultRow(standalone.stdout)?.result ?? '', /42/);
  await writeFile(script, JSON.stringify([{ calls: [{ name: 'team_task_create',
    arguments: {subject: 'Unexpected', description: 'Direct calls are not allowed'} }] }, { text: ['Completed.'] }]));
  const bypass = await exec(cli, ['headless', '--profile', configs.rust.profile, '--script', script,
    '--allow-tool', 'run_code', '--allow-tool', 'team_task_create', '--json', '--', prompt], manual);
  assert.equal(resultRow(bypass.stdout)?.error?.code, 'TOOL_NOT_FOUND');

  const samples = [];
  for (let index = -2; trials && index < trials; index++) {
    const sample = {};
    for (const engine of index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official']) {
      const result = await run(engine, configs[engine], 'nested', { measured: true });
      assert.deepEqual(result.result, reference.result);
      assert.deepEqual(dispatches(await history(configs[engine], result.id)), wanted);
      const { elapsedMs, processTree } = result;
      sample[engine] = { elapsedMs, ...(processTree && { processTree }) };
    }
    if (index >= 0) samples.push(sample);
  }
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    matchesOriginalSchemaAndResult: true, teamWriteAndReadback: true, orderedDispatchReadback: true,
    limitedSdk: true, escalationDenied: true, cancellation: true, originalResumedRustLog: true,
    deniedWithoutNode: true, programWithoutNestedTools: true, directNestedToolDenied: true,
    trials, warmups: trials ? 2 : 0, samples }, null, 2) + '\n');
}

async function testFileSurface() {
  const config = await configure('surface');
  const surfaces = [];
  for (let mask = 0; mask < 1 << fileTools.length; mask++) {
    const grants = fileTools.filter((_, index) => (mask & (1 << index)) !== 0);
    const result = await run('rust', config, 'surface', { grants });
    const text = result.system.map(block => block.text).join('\n\n');
    const instructions = [
      text.match(/`run_code` is the only tool you can call directly[^\r\n]+/)?.[0],
      text.match(/## Writing code for run_code[\s\S]+?\n```ts\n[\s\S]+?\n```/)?.[0],
    ];
    assert.ok(instructions.every(Boolean), text);
    const { name, description, input_schema: parameters } = result.schema;
    surfaces.push({ grants, schemas: [{ name, description, parameters }], instructions });
  }
  const split = text => {
    const match = /^(?<prefix>[\s\S]*?interface ToolArgsMap \{)(?<args>[\s\S]*?)(?<between>\}\n\ninterface ToolOutputMap \{)(?<outputs>[\s\S]*?)(?<suffix>\}\n\ntype ToolName[\s\S]*)$/.exec(text);
    assert.ok(match, text);
    return match.groups;
  };
  const [{ schemas, instructions: [only, empty] }] = surfaces;
  const { prefix, between, suffix } = split(empty);
  const bindings = Object.fromEntries(fileTools.map(name => {
    const surface = surfaces.find(value => value.grants.length === 1 && value.grants[0] === name);
    const { args, outputs } = split(surface.instructions[1]);
    return [name, { args: args.slice(1, -1), outputs: outputs.slice(1, -1) }];
  }));
  const section = (grants, key) => grants.length ? '\n' + grants.map(name => bindings[name][key]).join('\n') + '\n' : '';
  for (const surface of surfaces) {
    const { grants } = surface;
    assert.deepEqual(surface.schemas, schemas);
    assert.deepEqual(surface.instructions, [only, prefix + section(grants, 'args')
      + between + section(grants, 'outputs') + suffix]);
  }
  await writeFile(report, JSON.stringify({ version, schemas, only, prefix, between, suffix, bindings }, null, 2) + '\n');
}

async function testFileStartup() {
  assert.ok(trials >= 1);
  const config = await configure('startup');
  const readback = result => history(config, result.id);
  const matchSurface = (left, right) => {
    assert.deepEqual(left.schema, right.schema);
    assert.deepEqual(left.system, right.system);
  };
  const declarations = [];
  for (let mask = 0; mask < 1 << fileTools.length; mask++) {
    const grants = fileTools.filter((_, index) => (mask & (1 << index)) !== 0);
    const eager = await run('rust', config, 'surface', { grants, startup: 'eager' });
    const auto = await run('rust', config, 'surface', { grants });
    matchSurface(auto, eager);
    assert.equal(eager.ipc.length, 1, grants.join(','));
    assert.equal(auto.ipc.length, 0, grants.join(','));
    for (const result of [auto, eager]) assert.deepEqual(dispatches(await readback(result)), []);
    declarations.push({ grants, schemaSha256: createHash('sha256').update(JSON.stringify(auto.schema)).digest('hex'),
      systemSha256: createHash('sha256').update(JSON.stringify(auto.system)).digest('hex'),
      autoWorkers: auto.ipc.length, eagerWorkers: eager.ipc.length });
  }
  const custom = await configure('custom-limit', { readLimit: 37 });
  const customRun = await run('rust', custom, 'surface', { grants: ['read'] });
  assert.equal(customRun.ipc.length, 1);
  assert.match(JSON.stringify(customRun.system), /Defaults to 37\./);
  const session = await run('rust', config, 'file-nested');
  const first = await readback(session);
  assert.deepEqual(dispatches(first), ['read', 'read', 'write', 'edit', 'read']);
  const switched = await run('rust', config, 'resume', { startup: 'eager', resume: session.id });
  const second = await readback(switched);
  const resumed = await run('rust', config, 'resume', { resume: session.id });
  const third = await readback(resumed);
  assert.deepEqual(second.slice(0, first.length), first);
  assert.deepEqual(third.slice(0, second.length), second);
  assert.equal(switched.ipc.length, 1);
  assert.equal(resumed.ipc.length, 0);
  const script = join(config.workspace, 'repeated-program.json');
  await writeFile(script, JSON.stringify([
    ...[41, 42].map(value => ({ calls: [{ name: 'run_code',
      arguments: { code: `return ${value};`, description: 'Return fixture number' } }] })),
    { text: ['Completed.'] },
  ]));
  const repeated = await exec(cli, ['headless', '--profile', config.profile, '--script', script, '--allow-tool', 'run_code',
    '--permission-mode', 'read-only', '--json', '--', prompt],
  { cwd: config.workspace, env: { ...config.env, DSHR_BENCH_IPC: '1' }, timeout: 15000 });
  assert.equal(repeated.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length, 1);
  const results = repeated.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).filter(row => row.type === 'tool_result');
  assert.equal(results.length, 2);
  for (const [index, result] of results.entries()) assert.match(result.result, new RegExp(String(index + 41)));

  const measure = ({ elapsedMs, firstRequestMs, ipc, processTree }, events) => {
    const result = events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === callId);
    const rootCallMs = result ? result.time - events[result.sourceEventSeqs[0]].time : undefined;
    return { elapsedMs, firstRequestMs, workers: ipc.length, processTree, rootCallMs };
  };
  const samples = { idle: [], invoked: [] };
  for (let index = -2; index < trials; index++) {
    for (const [name, mode] of [['idle', 'surface'], ['invoked', 'file-nested']]) {
      const pair = {};
      for (const label of index % 2 === 0 ? ['eager', 'auto'] : ['auto', 'eager']) {
        const result = await run('rust', config, mode, { startup: label === 'eager' ? label : undefined, measured: true });
        const events = await readback(result);
        assert.equal(result.ipc.length, name === 'idle' && label === 'auto' ? 0 : 1);
        assert.deepEqual(dispatches(events), name === 'idle' ? [] : ['read', 'read', 'write', 'edit', 'read']);
        if (name === 'invoked') {
          assert.equal(result.result.error, false, result.result.text);
          assert.equal(await readFile(join(config.workspace, 'seed.txt'), 'utf8'), 'updated\nbeta\n');
          assert.equal(await readFile(join(config.workspace, 'created.txt'), 'utf8'), 'fresh\n');
        }
        pair[label] = { result, measure: measure(result, events) };
      }
      matchSurface(pair.auto.result, pair.eager.result);
      assert.deepEqual(pair.auto.result.result, pair.eager.result.result);
      if (index >= 0) samples[name].push({ eager: pair.eager.measure, auto: pair.auto.measure });
    }
  }
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    declarations, customReadLimitUsedEager: true, sameProfileSessionSwitch: true, originalLogReadback: true,
    twoInvocationsShareWorker: true,
    trials, warmups: 2, samples }, null, 2) + '\n');
}

try {
  await (fixture === 'file-surface' ? testFileSurface() : fixture === 'file-startup-ab' ? testFileStartup()
    : fileFixture ? testFiles() : testTeam());
} finally {
  server.close();
}
