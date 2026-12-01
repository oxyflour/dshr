import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installation, report, candidate, mode] = process.argv.slice(2);
assert.ok(installation && report);
assert.ok(mode === undefined || (mode === '--native' && candidate));
const install = resolve(installation);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-headless', 'dsh-goal', 'dsh-goal-round-driver', 'dsh-tool-goal']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const { foldGoal } = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-goal')));
const root = await mkdtemp(join(tmpdir(), 'dshr-goal-round-stock-'));
const workspace = join(root, 'workspace');
await mkdir(workspace);
const task = 'Use the goal tools to track this long-running verification fixture.';
const objective = 'Finish verifying the goal round sample.';
const answer = 'Original goal round finished.';
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => [
  'path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata',
].includes(key.toLowerCase())));
Object.assign(env, { DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'),
  DSH_TELEMETRY_MODE: 'DISABLED', DEEPSEEK_API_KEY: fixtureKey });

const toolId = name => 'fixture_' + name + (active.rearm ? '_rearm' : active.reopen ? '_reopen' : active.paused ? '_paused' : '');
function sendTool(body, expected, name, args, property) {
  const request = { ...body, messages: body.messages.map(message => ({
    ...message, content: message.content.filter(block => block.type !== 'tool_result'),
  })) };
  return messagesAnswer(request, [{ name, id: toolId(name), args, property }], workspace, false, expected);
}
function sendText(body, expected, text) {
  return messagesAnswer(body, 'text', workspace, false, expected)
    .replace(JSON.stringify(chunks[0]), JSON.stringify(text)).replace(JSON.stringify(chunks[1]), '""');
}
function resultBlock(body, name) {
  return body.messages.flatMap(row => row.content).find(block =>
    block.type === 'tool_result' && block.tool_use_id === toolId(name));
}
function toolResult(body, name) {
  const block = resultBlock(body, name);
  assert.ok(block && block.is_error !== true, JSON.stringify(block));
  const text = typeof block.content === 'string' ? block.content : block.content.map(item => item.text).join('');
  return JSON.parse(text);
}
const result = (body, name) => toolResult(body, name).goal;

let active;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const buffers = [];
    for await (const chunk of request) buffers.push(chunk);
    const body = JSON.parse(Buffer.concat(buffers));
    const n = active.requests++;
    const cap = active.complete ? 2 : 1;
    let response;
    if (active.paused) {
      if (n === 0) {
        response = sendTool(body, task, 'update_goal', {
          goal_id: active.paused.id, revision: active.paused.revision, action: 'resume',
        });
      } else {
        assert.equal(n, 1);
        const error = resultBlock(body, 'update_goal');
        assert.equal(error.is_error, true);
        assert.match(JSON.stringify(error), /the model cannot resume a paused goal/);
        response = sendText(body, task, answer);
      }
    } else if (active.reopen || active.rearm) {
      const hasRound = body.messages.some(row => row.content.some(block => block.text?.includes('<goal_round>')));
      assert.equal(hasRound, Boolean(active.rearm && n === 3));
      if (n === 0) {
        response = sendTool(body, task, 'get_goal', {});
      } else if (n === 1) {
        const value = toolResult(body, 'get_goal');
        assert.equal(value.activation, 'disarmed');
        assert.equal(value.goal.phase, 'active');
        assert.equal(value.goal.roundsStarted, 0);
        response = active.rearm ? sendTool(body, task, 'update_goal', {
          goal_id: value.goal.id, revision: value.goal.revision, action: 'resume',
        }) : sendText(body, task, answer);
      } else if (n === 2 && active.rearm) {
        const value = toolResult(body, 'update_goal');
        assert.equal(value.activation, 'armed');
        assert.equal(value.goal.revision, 2);
        response = sendText(body, task, 'Goal resumed.');
      } else {
        assert.ok(n === 3 && active.rearm);
        response = sendText(body, '<goal_round>', answer);
      }
    } else if (n === 0) {
      assert.ok(['get_goal', 'create_goal', 'update_goal'].every(name => body.tools.some(tool => tool.name === name)));
      response = sendTool(body, task, 'create_goal', { objective, max_goal_rounds: cap }, 'objective');
    } else if (n === 1) {
      active.goal = result(body, 'create_goal');
      assert.equal(active.goal.phase, 'active');
      assert.equal(active.goal.maxGoalRounds, cap);
      response = sendText(body, task, 'The goal was created.');
      if (active.park) response = response.replace('"stop_reason":"end_turn"', '"stop_reason":"max_tokens"');
    } else if (n === 2) {
      const round = body.messages.flatMap(message => message.content).find(part => part.text?.includes('<goal_round>'));
      assert.ok(round?.text.includes('Round: 1/' + cap));
      if (active.cancel) return; // Hold this admitted request until the CLI cancels it.
      if (active.reject) {
        response = sendTool(body, '<goal_round>', 'update_goal', {
          goal_id: active.goal.id, revision: active.goal.revision + (active.reject === 'stale' ? 1 : 0),
          action: active.reject === 'threshold' ? 'blocked' : 'complete',
          blocked_reason: 'The fixture requests an early block.',
        });
      } else {
        response = active.complete ? sendTool(body, '<goal_round>', 'get_goal', {})
          : sendText(body, '<goal_round>', answer);
      }
    } else if (n === 3 && active.reject) {
      const error = resultBlock(body, 'update_goal');
      assert.equal(error.is_error, true);
      assert.match(JSON.stringify(error), active.reject === 'threshold' ? /at least 3 consecutive/ : /revision no longer matches/);
      response = sendText(body, '<goal_round>', answer);
    } else if (n === 3 && active.complete) {
      const current = result(body, 'get_goal');
      assert.equal(current.id, active.goal.id);
      assert.equal(current.roundsStarted, 1);
      response = sendTool(body, '<goal_round>', 'update_goal', { goal_id: current.id, revision: current.revision,
        action: 'complete' }, 'revision');
    } else {
      assert.ok(n === 4 && active.complete);
      assert.equal(result(body, 'update_goal').phase, 'complete');
      response = sendText(body, '<goal_complete>', answer);
    }
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    active.errors.push(error.message);
    reply.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
env.DEEPSEEK_BASE_URL = 'http://127.0.0.1:' + server.address().port;
try {
  const execute = promisify(execFile);
  const preload = join(root, 'wait-for-goal-events.mjs');
  const headlessModule = pathToFileURL(require.resolve('@deepseek-ai/dsh-headless')).href;
  // The continuous-owner cases hold the standard runner briefly at each idle
  // boundary so the stock goal driver can publish its already scheduled work.
  await writeFile(preload, `import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
registerHooks({ load(url, context, next) {
  const result = next(url, context);
  if (url !== ${JSON.stringify(headlessModule)}) return result;
  const source = String(result.source);
  const checkpoint = 'const idleSeq = agent.session.seq;';
  assert.equal(source.split(checkpoint).length, 2);
  return { ...result, source: source.replace(checkpoint, checkpoint + '\\nawait new Promise(resolve => setTimeout(resolve, 100));') };
} });\n`);
  const cases = {};
  let unmodifiedHeadless;
  const stock = mode === '--native' ? [] :
    [['unmodified', true, false], ['complete', true, true], ['roundLimit', false, true]];
  for (const [name, complete, wait] of stock) {
    const data = join(root, name), patch = data + '.yml';
    await writeFile(patch, JSON.stringify([{ id: 'session-title-llm', disabled: true },
      { id: 'agent-instructions', disabled: true }, { id: 'llm-deepseek', config: { reasoningEffort: 'off', thinking: 'disabled' } },
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } }]));
    active = { complete, requests: 0, errors: [] };
    const start = performance.now();
    const { stdout, code = 0 } = await execute(process.execPath, [...(wait ? ['--import', pathToFileURL(preload).href] : []),
      join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'),
      '--profile', 'headless', '--patch', patch, '--json', '--', task], { cwd: workspace, env, timeout: 45000 })
      .catch(error => {
        assert.deepEqual(active.errors, []);
        if (!wait && error.code === 1 && error.stdout) return error;
        throw error;
      });
    const milliseconds = performance.now() - start;
    const rows = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    assert.equal(rows.at(-1).type, 'final');
    const readLog = () => withDshHistory(install, data, 'zstd', async store => {
      const handle = await store.open(rows[0].sessionId, 'read');
      try { return (await handle.read()).events; } finally { await handle.close(); }
    });
    const events = await readLog();
    const goal = foldGoal(events);
    const roundMessages = events.filter(event => event.type === 'user/message' && event.data.source.kind === 'goal');
    const changes = events.filter(event => event.type === 'goal/change').map(event => event.data.operation);
    if (!wait) {
      assert.ok([0, 1].includes(code));
      assert.equal(changes[0], 'create');
      assert.equal(active.goal.phase, 'active');
      unmodifiedHeadless = { exit: code, finalReason: rows.at(-1).reason, requests: active.requests,
        admittedRounds: roundMessages.length, lastGoalPhase: goal.goal.phase,
        turns: rows.filter(row => row.type === 'status' && row.phase === 'turn_start').map(row => row.turn) };
      continue;
    }
    assert.equal(rows.at(-1).reason.kind, 'completed');
    assert.equal(rows.at(-1).text, answer);
    assert.deepEqual(roundMessages.map(({ data: { source } }) => ({ revision: source.revision, round: source.round })), [{ revision: 1, round: 1 }]);
    assert.deepEqual(changes, ['create', complete ? 'complete' : 'block']);
    assert.equal(goal.goal.phase, complete ? 'complete' : 'blocked');
    if (!complete) assert.equal(goal.goal.blockedReason.code, 'round-limit');
    assert.equal(goal.roundsStarted, 1);
    assert.equal(active.requests, complete ? 5 : 3);
    const calls = events.filter(event => event.type === 'tool/call').map(event => event.data.name);
    assert.deepEqual(calls, complete ? ['create_goal', 'get_goal', 'update_goal'] : ['create_goal']);
    cases[name] = { changes, requests: active.requests, milliseconds, admittedRounds: roundMessages.length, calls };
    if (candidate) {
      const offline = { ...env };
      delete offline.DEEPSEEK_API_KEY;
      delete offline.DEEPSEEK_BASE_URL;
      const command = await execute(resolve(candidate), ['run', '--data-dir', data, '--session', rows[0].sessionId,
        '--dsh-install', install, '--json', '--', '/goal'], { cwd: workspace, env: offline, timeout: 20000 });
      const state = JSON.parse(command.stdout);
      assert.equal(state.kind, 'success');
      assert.ok(state.text.includes('Status: ' + goal.goal.phase));
      assert.ok(state.text.includes('Rounds: 1/' + goal.goal.maxGoalRounds));
      const adopted = await readLog();
      assert.deepEqual(adopted.slice(0, events.length), events);
      assert.deepEqual(foldGoal(adopted), goal);
      assert.deepEqual(adopted.slice(events.length).map(event => event.type), ['command/run', 'command/done']);
      cases[name].rustAdoptsOriginalRounds = true;
    }
  }
  const native = {};
  if (mode === '--native') {
    const emptyPathEnv = Object.fromEntries(Object.entries(env).filter(([key]) => key.toLowerCase() !== 'path'));
    emptyPathEnv.Path = '';
    const tools = ['get_goal', 'create_goal', 'update_goal'].flatMap(name => ['--allow-tool', name]);
    const run = async (data, end, extra = []) => {
      const start = performance.now();
      const { stdout, code = 0 } = await execute(resolve(candidate), ['headless', '--data-dir', data,
        '--workspace', workspace, '--reasoning-effort', 'off', ...tools, ...extra, '--json', '--', task],
      { cwd: workspace, env: emptyPathEnv, timeout: 12000 }).catch(error => {
        if (error.code === 1 && end !== 'completed') return error;
        throw error;
      });
      const milliseconds = performance.now() - start;
      assert.deepEqual(active.errors, []);
      const rows = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
      const id = rows[0].sessionId;
      assert.equal(rows.at(-1).type, 'final');
      assert.equal(rows.at(-1).reason.kind, end);
      assert.equal(code, end === 'completed' ? 0 : 1);
      const events = await withDshHistory(install, data, 'zstd', async store => {
        const handle = await store.open(id, 'read');
        try { return (await handle.read()).events; } finally { await handle.close(); }
      });
      return { id, events, rows, milliseconds, goal: foldGoal(events) };
    };
    for (const [name, config, end, operations, requests, rounds, phase] of [
      ['complete', { complete: true }, 'completed', ['create', 'complete'], 5, 1, 'complete'],
      ['roundLimit', {}, 'completed', ['create', 'block'], 3, 1, 'blocked'],
      ['blockedTooEarly', { reject: 'threshold' }, 'completed', ['create', 'block'], 4, 1, 'blocked'],
      ['staleRevision', { reject: 'stale' }, 'completed', ['create', 'block'], 4, 1, 'blocked'],
      ['cancel', { cancel: true }, 'aborted', ['create', 'pause'], 3, 1, 'paused'],
      ['park', { park: true }, 'max-tokens', ['create'], 2, 0, 'active'],
    ]) {
      active = { ...config, requests: 0, errors: [] };
      const data = join(root, 'rust-' + name);
      const { id, events, goal, rows, milliseconds } = await run(data, end,
        config.cancel ? ['--cancel-after-ms', '2250'] : []);
      if (end === 'completed') assert.equal(rows.at(-1).text, answer);
      assert.equal(goal.goal.phase, phase);
      assert.equal(goal.roundsStarted, rounds);
      if (phase === 'blocked') assert.equal(goal.goal.blockedReason.code, 'round-limit');
      assert.equal(active.requests, requests);
      assert.deepEqual(events.filter(event => event.type === 'goal/change').map(event => event.data.operation), operations);
      assert.deepEqual(events.filter(event => event.type === 'user/message' && event.data.source.kind === 'goal')
        .map(event => event.data.source), rounds ? [{ kind: 'goal', goalId: goal.goal.id, revision: 1, round: 1 }] : []);
      if (rounds) {
        const roundIndex = events.findIndex(event => event.type === 'user/message' && event.data.source.kind === 'goal');
        const request = events.slice(roundIndex + 1).find(event => event.type === 'request/header');
        assert.equal(request.data.startsSeries, true);
      }
      if (config.complete) {
        assert.ok(events.some(event => event.type === 'user/message'
          && event.data.source.kind === 'tool-goal' && event.data.content[0].text.includes('<goal_complete>')));
      }
      if (config.cancel) {
        assert.equal(events.at(-1).data.operation, 'pause');
        assert.equal(events.at(-2).data.reason.kind, 'aborted');
        active = { paused: goal.goal, requests: 0, errors: [] };
        const paused = await run(data, 'completed', ['--session-id', id]);
        assert.equal(active.requests, 2);
        assert.deepEqual(paused.events.slice(0, events.length), events);
        assert.deepEqual(paused.goal, goal);
        native.pausedResumeRejected = true;
      }
      native[name] = { operations, requests, rounds, phase, milliseconds, originalPersistenceReadback: true,
        ...(rounds ? { startsRequestSeries: true } : {}) };
      if (config.park) {
        await withDshHistory(install, data, 'zstd', async store => {
          const handle = await store.open(id, 'write');
          try {
            await handle.append([{
              type: 'agent/inbox/spliced', seq: events.length, time: events.at(-1).time,
              data: { target: 'next-turn', start: 0, inserted: [
                { id: 'fixture-stale-reservation', role: 'user',
                  source: { kind: 'goal', goalId: goal.goal.id, revision: 1, round: 1 },
                  content: [{ type: 'text', text: '<goal_round>stale</goal_round>' }] },
              ] },
            }]);
            await handle.flush();
          } finally { await handle.close(); }
        });
        active = { reopen: true, requests: 0, errors: [] };
        const resumed = await run(data, 'completed', ['--session-id', id]);
        assert.equal(active.requests, 2);
        assert.deepEqual(resumed.events.slice(0, events.length), events);
        assert.deepEqual(resumed.goal, goal);
        assert.deepEqual(resumed.events[events.length + 1].data,
          { target: 'next-turn', start: 0, removedCount: 1, inserted: [], outcome: 'canceled' });
        native.reopen = { requests: active.requests, phase, processActivation: 'disarmed', staleReservationCanceled: true };
        active = { rearm: true, requests: 0, errors: [] };
        const rearmed = await run(data, 'completed', ['--session-id', id]);
        assert.equal(active.requests, 4);
        assert.deepEqual(rearmed.events.slice(0, resumed.events.length), resumed.events);
        assert.equal(rearmed.goal.goal.phase, 'blocked');
        assert.equal(rearmed.goal.goal.revision, 3);
        assert.deepEqual(rearmed.events.filter(event => event.type === 'user/message'
          && event.data.source.kind === 'goal').map(event => event.data.source),
        [{ kind: 'goal', goalId: goal.goal.id, revision: 2, round: 1 }]);
        native.rearm = { requests: active.requests, admittedRevision: 2, phase: 'blocked' };
      }
    }
    const profilePatch = join(root, 'no-goal-driver.patch.yml');
    await writeFile(profilePatch, JSON.stringify([
      { id: 'goal-round-driver', disabled: true }, { id: 'session-title-llm', disabled: true },
      { id: 'llm-deepseek', config: { reasoningEffort: 'off', thinking: 'disabled' } },
    ]));
    const profile = join(root, 'no-goal-driver.json');
    await writeFile(profile, JSON.stringify({ dshInstall: install,
      dshProfile: { name: 'headless', home: env.DSH_HOME, patches: [profilePatch] } }));
    active = { requests: 0, errors: [] };
    const disabled = await run(join(root, 'rust-driver-disabled'), 'completed', ['--profile', profile]);
    assert.equal(active.requests, 2);
    assert.equal(disabled.goal.goal.phase, 'active');
    assert.equal(disabled.goal.roundsStarted, 0);
    native.disabledDriver = { requests: active.requests, toolsCanCreateGoal: true, admittedRounds: 0 };
  }
  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
    ...(candidate ? { cliSha256: createHash('sha256').update(await readFile(resolve(candidate))).digest('hex') } : {}),
    ...(mode === '--native' ? { native, emptyPath: true } :
      { unmodifiedHeadless, continuousOwner: { idleCheckpointWaitMs: 100, cases } }),
    fixedLocalMessagesFixture: true,
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
