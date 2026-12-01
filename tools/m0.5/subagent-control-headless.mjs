import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const pkg of ['dsh', 'dsh-subagent', 'dsh-tool-subagent-control']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const root = await mkdtemp(join(tmpdir(), 'dshr-control-headless-'));
const task = 'Run the isolated subagent control fixture.';
const childText = 'Only the fixture child receives this request.';
const childDone = 'Fixture child delivered its result.';
const control = ['list_agents', 'wait_agent'];
const spawnChild = { name: 'subagent', id: 'control_spawn', args: {
  name: 'reviewer', description: 'Review one fixture', prompt: childText,
} };
const wait = { name: 'wait_agent', id: 'control_wait', args: { timeout_ms: 10000 } };
const list = { name: 'list_agents', id: 'control_list', args: {} };
const inheritedEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
const replyRows = stdout => stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
const toolText = result => typeof result.content === 'string' ? result.content : result.content.map(block => block.text).join('');

let active;
const server = createServer(async (request, response) => {
  const run = active;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const buffers = [];
    for await (const chunk of request) buffers.push(chunk);
    const input = JSON.parse(Buffer.concat(buffers));
    const blocks = input.messages.flatMap(message => message.content);
    const visible = blocks.filter(block => block.type === 'text').map(block => block.text).join('\n');
    if (visible.includes(childText) && !visible.includes(task)) {
      run.childRequests++;
      if (run.wake) await run.releaseChild.promise;
      const answer = messagesAnswer(input, 'text', undefined, false, childText)
        .replace(JSON.stringify(chunks[0]), JSON.stringify(childDone)).replace(JSON.stringify(chunks[1]), '""');
      response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
      return;
    }

    const index = run.requests++;
    assert.ok(visible.includes(task), visible);
    const schemas = (input.tools ?? []).filter(tool => control.includes(tool.name)).sort((a, b) => a.name.localeCompare(b.name));
    assert.deepEqual(schemas.map(tool => tool.name), control);
    if (!run.official) assert.ok(input.tools.every(tool => !['send_message', 'interrupt_agent'].includes(tool.name)));
    if (index === 0) run.schemas = schemas;
    else assert.deepEqual(schemas, run.schemas);
    const results = blocks.filter(block => block.type === 'tool_result');
    for (const call of run.calls.slice(0, index)) {
      const row = results.find(block => block.tool_use_id === call.id);
      assert.ok(row, call.id);
      run.results.set(call.id, { error: row.is_error === true, text: toolText(row) });
    }
    if (run.wake && index === run.calls.length) {
      assert.ok(visible.includes(childDone), 'child notice did not reach the next Rust model step');
    }
    const trimmed = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const next = run.calls[index];
    const answer = messagesAnswer(trimmed, next ? [next] : 'text', undefined, false, task);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
    if (run.wake && next === wait) {
      await delay(450);
      run.releaseChild.resolve();
    }
  } catch (error) {
    run.error = error;
    run.releaseChild.resolve();
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const port = server.address().port;

async function setup(name) {
  const workspace = join(root, name), home = join(workspace, 'home'), data = join(workspace, 'sessions');
  const patch = join(workspace, 'patch.yml'), profile = join(workspace, 'profile.json');
  await mkdir(workspace);
  await writeFile(patch, JSON.stringify([
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { baseURL: `http://127.0.0.1:${port}`, reasoningEffort: 'off' } },
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-retry', disabled: true }, { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const env = { ...inheritedEnv, DSH_HOME: home, DSH_AGENTS_HOME: join(workspace, 'agents-home'), DSH_TELEMETRY_DISABLED: '1',
    DSHR_FIXTURE_PORT: String(port), DEEPSEEK_API_KEY: fixtureKey };
  return { workspace, patch, profile, data, env };
}

async function model(config, calls, { official = false, resume, wake = false } = {}) {
  active = { official, calls, wake, childRequests: 0, requests: 0, results: new Map(), releaseChild: Promise.withResolvers() };
  const options = { cwd: config.workspace, env: config.env, timeout: 50_000, maxBuffer: 4 * 1024 * 1024 };
  const args = official ? ['--import', guard, stock, '--profile', 'headless', '--patch', config.patch]
    : ['headless', '--profile', config.profile, ...control.flatMap(name => ['--allow-tool', name]),
      ...(calls.includes(spawnChild) ? ['--allow-tool', 'subagent'] : [])];
  if (resume) args.push('--session-id', resume);
  try {
    const { stdout } = await exec(official ? process.execPath : cli, [...args, '--json', '--', task], options);
    if (active.error) throw active.error;
    const rows = replyRows(stdout);
    assert.equal(rows.at(-1).text, chunks.join(''));
    return { ...active, id: rows[0].sessionId };
  } catch (error) {
    throw active.error ?? error;
  } finally {
    active.releaseChild.resolve();
  }
}

function history(config, id) {
  return withDshHistory(install, config.data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; }
    finally { await handle.close(); }
  });
}

async function scripted(config, label, grants, millis) {
  const file = join(config.workspace, label + '.json');
  await writeFile(file, JSON.stringify([{ calls: [{ name: 'wait_agent', arguments: wait.args }] }, { text: ['Finished.'] }]));
  const args = ['headless', '--profile', config.profile, '--script', file, ...grants.flatMap(name => ['--allow-tool', name]),
    ...(millis ? ['--cancel-after-ms', String(millis)] : []), '--json', '--', task];
  const started = performance.now();
  const result = await exec(cli, args, { cwd: config.workspace, env: config.env, timeout: 23_000 }).catch(error => {
    if (millis && error.code === 1) return error;
    throw error;
  });
  const rows = replyRows(result.stdout);
  return { rows, ms: performance.now() - started, result: rows.find(row => row.type === 'tool_result') };
}

try {
  const seed = await setup('stock-tree');
  const initial = await model(seed, [spawnChild], { official: true });
  assert.equal(initial.childRequests, 1);
  const prior = await history(seed, initial.id);
  assert.ok(prior.some(event => event.type === 'subagent/catalog' && event.data.name === 'reviewer'
    && event.data.mode === 'continuable'));
  const originalList = await model(seed, [list], { official: true, resume: initial.id });
  const adoptedList = { ...list, id: 'control_list_after_rust_adoption' };
  const rustList = await model(seed, [adoptedList], { resume: initial.id });
  assert.deepEqual(rustList.schemas, originalList.schemas);
  const listing = rustList.results.get(adoptedList.id);
  assert.deepEqual(listing, originalList.results.get(list.id));
  assert.equal(listing.error, false);
  assert.match(listing.text, /lead \[running\].*root agent/);
  assert.match(listing.text, /reviewer \[inactive\].*Review one fixture/);
  assert.deepEqual((await history(seed, initial.id)).slice(0, prior.length), prior);

  const rust = await setup('rust-wake');
  const woken = await model(rust, [spawnChild, wait], { wake: true });
  assert.equal(woken.childRequests, 1);
  assert.equal(woken.requests, 3);
  assert.deepEqual(woken.results.get(wait.id), { error: false, text: '{"timedOut":false}' });
  const events = await history(rust, woken.id);
  const notice = events.find(event => event.type === 'user/message' && event.data.source.kind === 'subagent-settled');
  assert.ok(notice && JSON.stringify(notice.data).includes(childDone));
  assert.equal(events.filter(event => event.type === notice.type && event.data.id === notice.data.id).length, 1);
  const dispatched = events.find(event => event.type === 'tool/call' && event.data.callId === wait.id);
  const accepted = events.find(event => event.type === 'agent/inbox/spliced'
    && event.data.inserted.some(message => message.id === notice.data.id));
  const settled = events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === wait.id);
  assert.ok(dispatched.seq < accepted.seq && accepted.seq < settled.seq && settled.seq < notice.seq);

  const invalid = { ...wait, id: 'control_invalid', args: { timeout_ms: 1 } };
  const rustInvalid = await model(rust, [invalid]);
  const stockInvalid = await model(seed, [invalid], { official: true });
  assert.deepEqual(rustInvalid.results.get(invalid.id), stockInvalid.results.get(invalid.id));
  assert.equal(rustInvalid.results.get(invalid.id).error, true);
  const expired = await scripted(rust, 'expired', ['wait_agent']);
  assert.equal(expired.result.result, '{"timedOut":true}');
  assert.ok(expired.ms >= 10000 && expired.ms < 20000, expired.ms);
  const cancelled = await scripted(rust, 'cancelled', ['wait_agent'], 3000);
  assert.equal(cancelled.rows.at(-1).reason.kind, 'aborted');
  assert.ok(cancelled.rows.some(row => row.type === 'tool_call') && cancelled.ms < 10000);
  const denied = await scripted(rust, 'denied', ['list_agents']);
  assert.match(denied.result.result, /Unknown tool|not authorized/);
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    tools: control, exactOfficialSchemas: true, originalContinuableTreeAfterRestart: listing.text,
    nativeChildWakesOriginalWait: true, childInboxDurableBeforeWaitResult: true,
    childNoticeDeliveredToNextStepOnce: true, originalLogReadback: true,
    invalidTimeoutMatchesOfficial: true, expiredMs: expired.ms, cancelledMs: cancelled.ms, ungrantedWaitRejected: true,
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
  assert.equal(dirname(root), resolve(tmpdir()));
  assert.ok(basename(root).startsWith('dshr-control-headless-'));
  await rm(root, { recursive: true, force: true });
}
