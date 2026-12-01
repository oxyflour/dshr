import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { chunks, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-agent-team', 'dsh-tool-agent-team', 'dsh-tool-executor-native']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const root = await mkdtemp(join(tmpdir(), 'dshr-team-headless-'));
const key = 'synthetic-team-headless-fixture-key';
const task = 'Run the isolated Team task fixture.';
const reopenTask = 'Read the previously committed Team task.';
const names = ['team_task_create', 'team_task_get', 'team_task_list', 'team_task_update'];
const call = (tool, id, args) => ({ name: 'team_task_' + tool, id: 'team_fixture_' + id, args });
const operations = [
  call('create', 'first', { subject: 'First', description: 'Prerequisite.' }),
  call('create', 'second', { subject: 'Second', description: 'Blocked.', blocked_by: ['task-1'] }),
  call('update', 'claim', { task_id: 'task-1', expected_revision: 1, action: 'claim' }),
  call('update', 'stale', { task_id: 'task-1', expected_revision: 1, action: 'complete' }),
  call('get', 'check', { task_id: 'task-1' }),
  call('update', 'complete', { task_id: 'task-1', expected_revision: 2, action: 'complete' }),
  call('list', 'ready', { ready: true }),
];
const reopenCall = call('get', 'reopen', { task_id: 'task-1' });
const inheritedEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));

let active;
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.url, '/team/v1/messages');
    assert.equal(request.headers['x-api-key'], key);
    const body = [];
    for await (const chunk of request) body.push(chunk);
    const input = JSON.parse(Buffer.concat(body));
    const requestIndex = active.requests++;
    const schema = (input.tools ?? []).filter(tool => names.includes(tool.name)).sort((a, b) => a.name.localeCompare(b.name));
    assert.deepEqual(schema.map(tool => tool.name), active.grants);
    assert.equal(JSON.stringify(input.system ?? '').includes('Agent Teams is available in this session.'), active.grants.length > 0);
    if (requestIndex === 0) active.schemas = schema;
    else assert.deepEqual(schema, active.schemas);

    const results = input.messages.flatMap(message => message.content).filter(block => block?.type === 'tool_result');
    const expected = active.calls.slice(0, requestIndex);
    active.results = expected.map(call => {
      const matches = results.filter(block => block.tool_use_id === call.id);
      assert.equal(matches.length, 1, call.id);
      const [{ content, is_error }] = matches;
      const text = typeof content === 'string' ? content : content.map(block => block.text).join('');
      return { error: is_error === true, text };
    });
    const withoutOutputs = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const next = active.calls[requestIndex];
    const answer = messagesAnswer(withoutOutputs, next ? [next] : 'text', undefined, false, active.prompt);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    active.failure = error;
    response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;

async function setup(name, enabled) {
  const workspace = join(root, name), home = join(workspace, 'home'), data = join(workspace, 'sessions');
  const patch = join(workspace, 'patch.yml'), profile = join(workspace, 'profile.json');
  await mkdir(workspace);
  await writeFile(patch, JSON.stringify([
    { id: 'agent-team', config: { defaultEnabled: enabled } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { baseURL: `http://127.0.0.1:${port}/team`, reasoningEffort: 'off' } },
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-retry', disabled: true }, { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const env = { ...inheritedEnv, DSH_HOME: home, DSH_AGENTS_HOME: join(workspace, 'agents-home'),
    DSH_TELEMETRY_DISABLED: '1', DSHR_FIXTURE_PORT: String(port), DEEPSEEK_API_KEY: key };
  return { workspace, data, patch, profile, env };
}

async function run(engine, config, { calls, prompt, grants, allow = grants, resume }) {
  active = { calls, prompt, grants, requests: 0 };
  const official = engine === 'official';
  const args = official ? ['--import', guard, stock, '--profile', 'headless', '--patch', config.patch]
    : ['headless', '--profile', config.profile, ...allow.flatMap(name => ['--allow-tool', name])];
  if (resume) args.push('--session-id', resume);
  const result = await exec(official ? process.execPath : cli, [...args, '--json', '--', prompt],
    { cwd: config.workspace, env: config.env, timeout: 45_000, maxBuffer: 4 * 1024 * 1024 })
    .catch(error => ({ ...error, failed: true }));
  if (active.failure) throw active.failure;
  assert.ok(!result.failed, result.stderr);
  assert.equal(active.requests, calls.length + 1);
  const rows = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(rows.at(-1).text, chunks.join(''));
  assert.ok(rows[0].sessionId);
  return { id: rows[0].sessionId, schemas: active.schemas, results: active.results };
}

function history(config, id) {
  return withDshHistory(install, config.data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; }
    finally { await handle.close(); }
  });
}

function teamEvents(events, id) {
  for (const [index, event] of events.entries()) assert.equal(event.seq, index);
  const eventsOf = type => events.filter(event => event.type === type);
  const modes = eventsOf('team/mode').map(event => event.data.enabled);
  const tasks = eventsOf('team/task').map(event => {
    assert.equal(event.data.teamId, id);
    assert.equal(event.data.version, 2);
    const { ownerId, ...task } = event.data.task;
    assert.ok(ownerId === undefined || ownerId === id);
    return task;
  });
  return { modes, tasks };
}

try {
  const official = await setup('official', true), rust = await setup('rust', true);
  const first = { calls: operations, prompt: task, grants: names };
  const reference = await run('official', official, first);
  const candidate = await run('rust', rust, first);
  assert.deepEqual(candidate.schemas, reference.schemas);
  assert.deepEqual(candidate.results, reference.results);
  assert.equal(candidate.results[3].error, true);
  assert.equal(JSON.parse(candidate.results[4].text).revision, 2);
  assert.equal(JSON.parse(candidate.results[5].text).status, 'completed');
  assert.equal(JSON.parse(candidate.results[6].text).tasks[0].id, 'task-2');
  const initial = await history(rust, candidate.id);
  const board = teamEvents(initial, candidate.id);
  assert.deepEqual(board, teamEvents(await history(official, reference.id), reference.id));
  assert.deepEqual(board.modes, [true]);
  assert.deepEqual(board.tasks.map(({ id, revision }) => [id, revision]),
    [['task-1', 1], ['task-2', 1], ['task-1', 2], ['task-1', 3]]);

  const reopened = { calls: [reopenCall], grants: names, prompt: reopenTask, resume: candidate.id };
  const rustResume = await run('rust', rust, reopened);
  assert.deepEqual(rustResume.results, [{ error: false, text: candidate.results[5].text }]);
  const originalResume = await run('official', rust, { ...reopened, calls: [{ ...reopenCall, id: 'team_fixture_original_reopen' }] });
  assert.deepEqual(originalResume.results, rustResume.results);
  const final = await history(rust, candidate.id);
  assert.deepEqual(final.slice(0, initial.length), initial);
  assert.deepEqual(teamEvents(final, candidate.id), board);

  const disabled = await setup('disabled', false);
  const absent = { calls: [], prompt: task, grants: [], allow: names };
  for (const engine of ['official', 'rust']) {
    const result = await run(engine, disabled, absent);
    assert.deepEqual(teamEvents(await history(disabled, result.id), result.id), { modes: [], tasks: [] });
  }
  const disabledId = 'session-team-explicitly-disabled';
  await withDshHistory(install, rust.data, 'zstd', store => writeHistory(store, disabledId, rust.workspace,
    [{ seq: 0, time: historyTime, type: 'team/mode', data: { enabled: false } }]));
  await run('rust', rust, { ...absent, resume: disabledId });
  assert.deepEqual(teamEvents(await history(rust, disabledId), disabledId), { modes: [false], tasks: [] });

  const notGranted = join(rust.workspace, 'not-granted.json');
  await writeFile(notGranted, JSON.stringify([
    { calls: [{ name: names[0], arguments: operations[0].args }] }, { text: ['Rejected.'] },
  ]));
  const denied = await exec(cli, ['headless', '--profile', rust.profile, '--session-id', candidate.id,
    '--script', notGranted, '--allow-tool', 'team_task_list', '--json', '--', task],
  { cwd: rust.workspace, env: rust.env, timeout: 20_000 });
  const rejection = denied.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).find(row => row.type === 'tool_result');
  assert.ok(rejection && /Unknown tool|not authorized/.test(rejection.result), denied.stdout);
  assert.deepEqual(teamEvents(await history(rust, candidate.id), candidate.id), board);

  const delayed = join(rust.workspace, 'cancelled.json');
  await writeFile(delayed, JSON.stringify([
    { text: ['Waiting.'], delay_ms: 10_000, calls: [{ name: names[0], arguments: operations[0].args }] },
    { text: ['Unexpected completion.'] },
  ]));
  const cancelled = await exec(cli, ['headless', '--profile', rust.profile, '--session-id', candidate.id,
    '--script', delayed, '--allow-tool', names[0], '--cancel-after-ms', '3000', '--json', '--', task],
  { cwd: rust.workspace, env: rust.env, timeout: 20_000 }).catch(error => error);
  const stopped = cancelled.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.ok(stopped.some(row => row.type === 'text' && row.text === 'Waiting.'), cancelled.stderr);
  assert.ok(!stopped.some(row => row.type === 'tool_call'), cancelled.stdout);
  assert.notEqual(stopped.at(-1).reason?.kind, 'completed');
  assert.deepEqual(teamEvents(await history(rust, candidate.id), candidate.id), board);

  const proof = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    scope: 'Rust Headless root session with pinned Node task board', loopbackMessages: true,
    tools: names, exactOriginalSchemaAndResults: true, firstTurnRequests: operations.length + 1,
    startupEnabledOnce: true, defaultOffAndPersistedOff: true, ungrantedCreateRejected: true,
    modelCancelledBeforeDispatchWithoutTaskWrite: true,
    staleRevisionRejected: true, dependencyUnblocked: true, rustAndOfficialRestart: true, board };
  await writeFile(report, JSON.stringify(proof, null, 2) + '\n');
  console.log(JSON.stringify(proof));
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
  assert.equal(dirname(root), resolve(tmpdir()));
  assert.ok(basename(root).startsWith('dshr-team-headless-'));
  await rm(root, { recursive: true, force: true });
}
