import assert from 'node:assert/strict';
import { execFile, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir, release } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installation, executable, report] = process.argv.slice(2);
assert.ok(installation && executable && report);
const install = resolve(installation), cli = resolve(executable);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
const load = async (name, expected = version) => {
  const pkg = '@deepseek-ai/' + name;
  assert.equal(require(pkg + '/package.json').version, expected);
  return import(pathToFileURL(require.resolve(pkg)));
};
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const root = await mkdtemp(join(tmpdir(), 'dshr-command-'));
const home = join(root, 'home'), alternateHome = join(root, 'alternate-home');
const workspace = join(root, '中文工作区'), data = join(root, 'sessions');
await Promise.all([home, alternateHome, workspace].map(path => mkdir(path)));
const anon = '12345678-1234-4321-9876-abcdefabcdef';
const alternateAnon = 'bacdefab-4321-1234-8765-abcdefabcdef';
await writeFile(join(home, '.anonymous-user-id'), anon + '\n');
await writeFile(join(alternateHome, '.anonymous-user-id'), alternateAnon + '\n');
process.env.DSH_HOME = home;
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => [
  'path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'home', 'localappdata', 'programdata',
].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });
const sessionId = 'feedback-fixture';
const feedback = '/feedback \t\u3000验证反馈与会话记录\ufeff\n';
const cases = [{ line: feedback, status: 0 }, { line: '/feedback  \ufeff', status: 1 },
  { line: '/feedback this line has an attachment', attachments: true, status: 1 }];
const misses = ['/feedback-extra no such command', '/feedback/path', ' /feedback starts with space', '/Feedback uppercase'];
const normalize = events => events.map(({ type, data }) => ({ type,
  data: 'commandId' in data ? { ...data, commandId: '<command>' } : data }));

const [{ Context }, { default: Sessions, Session, SessionId }, commands, feedbackPlugin, compact] = await Promise.all([
  load('cordis', '4.1.0'), load('dsh-session'), load('dsh-commands'), load('dsh-command-feedback'), load('dsh-command-compact'),
]);
const context = new Context();
let stock;
try {
  await context.plugin(Sessions);
  await context.plugin(commands.default);
  await context.plugin(feedbackPlugin);
  let compactCalls = 0;
  context.provide('compaction', { async compactNow() { compactCalls++; return null; } });
  await context.plugin(compact);
  const session = Session.create(SessionId(sessionId));
  const agent = { id: session.id, ctx: context, session };
  const signal = new AbortController().signal;
  assert.deepEqual(context.commands.list(agent).map(item => item.name), ['compact', 'feedback']);
  stock = [];
  for (const row of cases) {
    const start = session.seq;
    const result = await context.commands.execute(agent, row.line, row.attachments ? [{}] : [], signal);
    stock.push({ result: result.result, events: normalize(session.snapshotEvents(start)) });
  }
  let start = session.seq;
  for (const line of misses) assert.equal(await context.commands.execute(agent, line, [], signal), undefined);
  assert.equal(session.seq, start);
  assert.deepEqual((await context.commands.execute(agent, '/compact extra', [], signal)).result,
    { kind: 'error', text: 'Usage: /compact (no arguments)' });
  assert.deepEqual((await context.commands.execute(agent, '/compact', [], signal)).result,
    { kind: 'success', text: 'No compactable history yet.' });
  assert.equal(compactCalls, 1);
  assert.equal(session.seq - start, 4);
  const echo = await context.commands.register({ name: 'echo', description: 'Fixture echo',
    handler: ({ rawInput }) => ({ kind: 'success', text: rawInput }) });
  assert.deepEqual(context.commands.list(agent).map(item => item.name), ['compact', 'echo', 'feedback']);
  const line = '/echo\t中文  \n';
  start = session.seq;
  const got = await context.commands.execute(agent, line, [], signal);
  assert.equal(got.result.text, line.slice(5));
  assert.equal(session.snapshotEvents(start)[0].data.args, line.slice(5));
  await echo();
  assert.equal(await context.commands.execute(agent, line, [], signal), undefined);
} finally {
  await context.fiber.dispose();
}

function invoke(args, status = 0, environment = env) {
  const result = spawnSync(cli, args, { cwd: workspace, env: environment, encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  assert.equal(result.status, status, result.stderr + '\n' + result.stdout);
  return result;
}
const script = join(root, 'offline-model.json');
await writeFile(script, '[{"text":["fixture reply"]}]');
const runArgs = ['run', '--data-dir', data, '--session', sessionId];
const commandArgs = [...runArgs, '--dsh-install', install, '--json'];
const nativeEnv = Object.fromEntries(Object.entries(env).filter(([key]) => key.toLowerCase() !== 'path'));
nativeEnv.Path = '';
invoke([...runArgs, '--script', script, '--', 'Seed a session.'], 0, nativeEnv);
const log = async (base = data, id = sessionId) => withDshHistory(install, base, 'zstd', async store => {
  const handle = await store.open(id, 'read');
  try { return (await handle.read()).events; } finally { await handle.close(); }
});
for (const [index, row] of cases.entries()) {
  const before = (await log()).length;
  const args = [...commandArgs, ...(row.attachments ? ['--attach-image', join(workspace, 'never-opened.png')] : []), '--', row.line];
  const result = invoke(args, row.status);
  const { commandId, ...value } = JSON.parse(result.stdout);
  assert.ok(commandId);
  assert.deepEqual(value, stock[index].result);
  const appended = (await log()).slice(before);
  assert.deepEqual(normalize(appended), stock[index].events);
  assert.equal(appended.at(-1).data.commandId, commandId);
}
const beforeCancel = await log();
invoke([...commandArgs, '--cancel-after-ms', '0', '--', feedback], 130);
assert.deepEqual(await log(), beforeCancel);
const originalWrite = invoke([...commandArgs, '--persistence', 'dsh', '--', feedback]);
const { commandId: mixedId, ...mixedResult } = JSON.parse(originalWrite.stdout);
assert.deepEqual(mixedResult, stock[0].result);
const mixedAppend = (await log()).slice(beforeCancel.length);
assert.deepEqual(normalize(mixedAppend), stock[0].events);
assert.equal(mixedAppend.at(-1).data.commandId, mixedId);
for (const line of misses) {
  const before = (await log()).length;
  const output = invoke([...runArgs, '--script', script, '--', line], 0, nativeEnv);
  assert.ok(!output.stderr.includes('DSHR_NODE_IPC '));
  const delta = (await log()).slice(before);
  assert.equal(delta.find(event => event.type === 'user/message').data.content[0].text, line);
  assert.ok(!delta.some(event => event.type.startsWith('command/')));
}
const patch = join(root, 'disabled.yml'), profile = join(root, 'profile.json');
await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home: alternateHome } }));
const changed = JSON.parse(invoke(['run', '--profile', profile, '--session', sessionId, '--json', '--', feedback]).stdout);
assert.match(changed.text, new RegExp(alternateAnon));
await writeFile(patch, JSON.stringify([{ id: 'command-feedback', disabled: true }]));
await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home, patches: [patch] } }));
const beforeDisabled = await log();
assert.match(invoke(['run', '--profile', profile, '--session', sessionId, '--', feedback], 1).stderr, /command-feedback/);
assert.deepEqual(await log(), beforeDisabled);

const plain = '/feedback Headless sends this task to the model.';
const stockData = join(root, 'stock-headless'), nativeData = join(root, 'rust-headless');
await writeFile(patch, JSON.stringify([{ id: 'session-title-llm', disabled: true },
  { id: 'agent-instructions', disabled: true }, { id: 'llm-deepseek', config: { reasoningEffort: 'off', thinking: 'disabled' } },
  { id: 'session-persistence-jsonl', config: { root: stockData, compression: 'zstd' } }]));
let seen = 0;
const errors = [];
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const buffers = [];
    for await (const chunk of request) buffers.push(chunk);
    const body = JSON.parse(Buffer.concat(buffers));
    assert.ok(body.messages.some(message => message.role === 'user'
      && message.content.some(block => block.type === 'text' && block.text === plain)));
    seen++;
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(body, 'text', workspace, false, plain));
  } catch (error) {
    errors.push(error.message);
    reply.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
try {
  const provider = { DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port };
  const execute = promisify(execFile);
  for (const [program, args, base, launchEnv] of [
    [process.execPath, [join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'), '--profile', 'headless', '--patch', patch], stockData, env],
    [cli, ['headless', '--data-dir', nativeData, '--reasoning-effort', 'off'], nativeData, nativeEnv],
  ]) {
    const { stdout } = await execute(program, [...args, '--json', '--', plain], { cwd: workspace,
      env: { ...launchEnv, ...provider }, timeout: 40000 }).catch(error => {
      assert.deepEqual(errors, []);
      throw error;
    });
    const rows = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    assert.equal(rows.at(-1).reason.kind, 'completed');
    const events = await log(base, rows[0].sessionId);
    assert.equal(events.find(event => event.type === 'user/message').data.content[0].text, plain);
    assert.ok(!events.some(event => event.type.startsWith('command/') || event.type === 'feedback/record'));
  }
  assert.equal(seen, 2);
  assert.deepEqual(errors, []);
} finally {
  server.closeAllConnections();
  server.close();
}
await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  originalRegistryOrderingAndUnload: true, originalRawArgumentPreservation: true,
  originalCompactUsageAndStandaloneLifecycle: true, originalReadsRustFeedback: true,
  runFeedbackWithoutModelKey: true, pairedLifecycle: true, feedbackTextOnlyInFeedbackEvent: true,
  originalAndRustPersistenceShareFeedbackLifecycle: true,
  blankAndAttachmentRejectedWithoutRecord: true, configuredDshHomeUsed: true,
  cancelAndDisabledLeaveLogUnchanged: true, unknownInputsAreOrdinaryPromptsWithEmptyPath: true,
  originalAndRustHeadlessForwardSlashTask: true,
}, null, 2) + '\n');
