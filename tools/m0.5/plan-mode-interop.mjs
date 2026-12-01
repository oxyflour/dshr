import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [installation, executable, report] = process.argv.slice(2);
assert.ok(installation && executable && report);
const install = resolve(installation), cli = resolve(executable);
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
const load = (name, expected = version) => {
  const pkg = '@deepseek-ai/' + name;
  assert.equal(require(pkg + '/package.json').version, expected);
  return import(pathToFileURL(require.resolve(pkg)));
};
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const [{ Context }, { Session, SessionId }, ...originalPlugins] = await Promise.all([
  load('cordis', '4.1.0'), load('dsh-session'), load('dsh-session-projection'), load('dsh-agent'),
  load('dsh-system-prompt'), load('dsh-tools'), load('dsh-tool-executor-native'), load('dsh-commands'),
  load('dsh-user-questions'), load('dsh-plan-mode'),
]);
const root = await mkdtemp(join(tmpdir(), 'dshr-plan-mode-'));
const data = join(root, 'sessions'), workspace = join(root, 'workspace'), home = join(root, 'home');
await mkdir(workspace);
let sessionId;
const profile = join(root, 'profile.json'), patch = join(root, 'plan.yml');
const section = 'Locked fixture plan guidance 中文.';
const persona = 'Fixture persona.';
const tool = 'exit_plan_mode';
const pro = 'deepseek-v4-pro';
const stockCli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => [
  'path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata',
].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents-home'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DSHR_BENCH_IPC: '1' });
let active;
const captures = {};
const server = createServer(async (req, res) => {
  try {
    assert.ok(active, 'unexpected model request');
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    const parts = [];
    for await (const part of req) parts.push(part);
    const body = JSON.parse(Buffer.concat(parts));
    assert.equal(body.model, pro);
    const initial = active.requests.length === 0;
    active.requests.push(body);
    const next = initial && active.review ? [{ name: tool, id: active.review, args: { plan: '# Fixture plan\n\nInspect sample.' } }] : 'text';
    if (!initial && active.review) {
      const result = body.messages.flatMap(message => message.content)
        .find(block => block.type === 'tool_result' && block.tool_use_id === active.review);
      assert.equal(result?.is_error, true);
    }
    const input = { ...body, messages: body.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const response = messagesAnswer(input, next, workspace, false, active.prompt);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    if (active) active.failure = error;
    res.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
env.DEEPSEEK_BASE_URL = 'http://127.0.0.1:' + server.address().port;
const setPatch = (extra = []) => writeFile(patch, JSON.stringify([
  { id: 'agent-default-model', config: { provider: 'deepseek-official', model: pro } },
  { id: 'agent-instructions', disabled: true }, { id: 'session-title-llm', disabled: true },
  { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off', maxTokens: 256 } },
  { id: 'system-prompt', config: { includeHarnessIdentity: false, personaPrefix: persona } },
  { id: 'plan-mode', config: { section } }, ...extra,
]));
await setPatch();
await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home, patches: [patch] } }));

const withHandle = use => withDshHistory(install, data, 'zstd', async store => {
  const handle = await store.open(sessionId, 'read');
  try { return await use(handle); } finally { await handle.close(); }
});
const log = () => withHandle(async handle => (await handle.read()).events);
const planEvents = events => events.filter(event => event.type === 'plan/mode').map(event => event.data.active);
const base = () => ['run', '--profile', profile, '--session', sessionId, '--workspace', workspace, '--allow-tool', tool];
const run = (binary, args) => exec(binary, args, { cwd: workspace, env, timeout: 45_000, maxBuffer: 4 * 1024 * 1024 });
async function command(line) {
  active = undefined;
  return JSON.parse((await run(cli, [...base(), '--json', '--', line])).stdout);
}
async function task(label, prompt, { review, line = prompt, original = false, headless = false } = {}) {
  active = { prompt, review, requests: [] };
  const fresh = original && !sessionId;
  const args = original ? [stockCli, '--profile', 'headless', '--patch', patch, ...(fresh ? ['--json'] : ['--session-id', sessionId]), '--', line]
    : headless ? ['headless', '--profile', profile, '--session-id', sessionId, '--workspace', workspace, '--allow-tool', tool, '--', line]
    : [...base(), '--', line];
  const { stdout } = await run(original ? process.execPath : cli, args).catch(error => { throw active.failure ?? error; });
  if (active.failure) throw active.failure;
  if (fresh) {
    const records = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    assert.equal(records[0].type, 'session');
    sessionId = records[0].sessionId;
    assert.ok(sessionId);
    assert.equal(records.at(-1).type, 'final');
  } else {
    assert.equal(stdout.trim(), chunks.join(''));
  }
  assert.equal(active.requests.length, review ? 2 : 1);
  const first = active.requests[0];
  const latestSystem = [...first.messages.filter(message => message.role === 'system')].at(-1)?.content ?? first.system;
  const declaration = first.tools?.find(item => item.name === tool);
  captures[label] = { guide: JSON.stringify(latestSystem).includes(section), disclosed: Boolean(declaration) };
  if (captures[label].guide) {
    assert.ok(JSON.stringify(latestSystem).includes(persona + '\\n\\n' + section), label + ' did not retain original prompt order');
  }
  return declaration;
}
async function originalCommand(line) {
  return withHandle(async handle => {
    const { events } = await handle.read();
    const ctx = new Context();
    try {
      for (const plugin of originalPlugins.slice(0, -1)) await ctx.plugin(plugin.default ?? plugin);
      await ctx.plugin(originalPlugins.at(-1).default, { section });
      const session = Session.fromRestore(SessionId(sessionId), events, handle.header, handle.inheritedEventCount, 'detached');
      const notices = [], messages = [];
      const agent = { id: sessionId, ctx, session, status: 'idle', inject: m => notices.push(m), steer: m => messages.push(m) };
      const detach = await ctx.agents.register(agent);
      try {
        const start = session.seq;
        const receipt = await ctx.commands.execute(agent, line, [], new AbortController().signal);
        return { text: receipt.result.text, effects: planEvents(session.snapshotEvents(start)),
          notices: notices.map(message => message.content[0].text), messages: messages.map(message => message.content[0].text) };
      } finally { await detach(); }
    } finally { await ctx.fiber.dispose(); }
  });
}

try {
  await task('before', 'Initial task.', { original: true });
  const initial = await log();
  active = undefined;
  await assert.rejects(run(cli, [...base(), '--cancel-after-ms', '0', '--', '/plan']), { code: 130 });
  assert.deepEqual(await log(), initial);
  const enter = await originalCommand('/plan');
  assert.equal((await command('/plan')).text, enter.text);
  const entry = (await log()).slice(initial.length);
  assert.deepEqual(planEvents(entry), enter.effects);
  assert.deepEqual(entry.map(event => event.type), ['command/run', 'plan/mode', 'command/done', 'agent/inbox/spliced']);
  assert.deepEqual(enter.notices, ['The user switched this session to plan mode.']);
  const repeated = await originalCommand('/plan');
  assert.equal((await command('/plan')).text, repeated.text);
  assert.deepEqual(planEvents(await log()), [true]);
  const rustSchema = await task('rustActive', 'Check plan review.', { review: 'fixture_plan_rust' });
  const rustReview = (await log()).find(event => event.type === 'tool/result' && event.data.message.toolCallId === 'fixture_plan_rust');
  assert.equal(rustReview.data.error.code, 'NO_PROVIDER');
  const beforeStock = await log();
  const stockSchema = await task('stockActive', 'Original plan review.', { review: 'fixture_plan_stock', original: true });
  const afterStock = await log();
  assert.deepEqual(afterStock.slice(0, beforeStock.length), beforeStock);
  assert.deepEqual(rustSchema, stockSchema);
  const stockReview = afterStock.find(event => event.type === 'tool/result' && event.data.message.toolCallId === 'fixture_plan_stock');
  assert.deepEqual(rustReview.data.error, stockReview.data.error);
  assert.deepEqual(rustReview.data.message.content, stockReview.data.message.content);
  assert.deepEqual(planEvents(afterStock), [true]);

  const leave = await originalCommand('/plan off');
  assert.equal((await command('/plan off')).text, leave.text);
  assert.deepEqual(planEvents((await log()).slice(afterStock.length)), leave.effects);
  assert.deepEqual(leave.notices, ['The user switched this session back to the default mode.']);
  await task('rustExited', 'Continue after plan.', { headless: true });
  const embedded = '查看合成样例';
  const submitted = await originalCommand('/plan  ' + embedded);
  assert.deepEqual(submitted.messages, [embedded]);
  await task('rustQueued', embedded, { line: '/plan  ' + embedded });
  assert.deepEqual(planEvents(await log()), [true, false, true]);
  const routed = (await log()).filter(event => event.type === 'user/message' && event.data.content[0].text === embedded);
  assert.equal(routed.length, 1);
  assert.equal(routed[0].data.source.kind, 'user');
  assert.deepEqual(captures, {
    before: { guide: false, disclosed: false }, rustActive: { guide: true, disclosed: true },
    stockActive: { guide: true, disclosed: true }, rustExited: { guide: false, disclosed: true },
    rustQueued: { guide: true, disclosed: true },
  });
  const beforeDisabled = await log();
  await setPatch([{ id: 'plan-mode', disabled: true }]);
  await assert.rejects(command('/plan off'), /plan-mode/);
  assert.deepEqual(await log(), beforeDisabled);
  await task('rustDisabled', 'Run with the plan plugin disabled.');
  assert.deepEqual(captures.rustDisabled, { guide: false, disclosed: false });
  assert.deepEqual(planEvents(await log()), [true, false, true]);
  await setPatch([{ id: 'user-questions', disabled: true }]);
  await task('noQuestions', 'Run without the question service.', { review: 'fixture_plan_no_questions' });
  const withoutQuestions = (await log()).find(event => event.type === 'tool/result' && event.data.message.toolCallId === 'fixture_plan_no_questions');
  assert.match(withoutQuestions.data.message.content[0].text, /no user-questions channel is available/);

  await writeFile(profile, '\uFEFF' + JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home } }));
  for (const line of ['/plan off', '/plan', '/plan off']) {
    assert.equal((await command(line)).kind, 'success');
  }
  const planModes = planEvents(await log());
  assert.deepEqual(planModes, [true, false, true, false, true, false]);

  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), sameProfileAndLogs: true,
    originalCommandTransitions: true, stockHeadlessAdoption: true, originalReviewNoProvider: true,
    retainedDisclosure: true, cancelledCommandPreservesHistory: true, queuedPromptDeliveredOnce: true, disabledPreservesHistory: true,
    disabledPlanDoesNotPublishGuidance: true, disabledQuestionsDoesNotOpenReview: true,
    unpatchedProfileCommands: true, planModes, captures,
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
