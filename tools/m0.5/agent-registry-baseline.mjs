import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [installation, report] = process.argv.slice(2);
assert.ok(installation && report);
const require = createRequire(join(resolve(installation), 'package.json'));
const version = '0.2.2-rc.5';
async function load(name, expected = version) {
  const pkg = '@deepseek-ai/' + name;
  assert.equal(require(pkg + '/package.json').version, expected);
  return import(pathToFileURL(require.resolve(pkg)));
}
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const [{ Context }, { Session, SessionId }, { default: Projections }, { default: AgentRegistry }] = await Promise.all([
  load('cordis', '4.1.0'), load('dsh-session'), load('dsh-session-projection'), load('dsh-agent'),
]);
const context = new Context();
try {
  await context.plugin(Projections);
  await context.plugin(AgentRegistry);
  const agents = context.agents;
  const id = SessionId('registry-fixture');
  const session = Session.create(id);
  const boundaries = [structuredClone(agents.turnBoundaryOf(session))];
  for (const [kind, data] of [
    ['turn/start', { turn: 1 }], ['step/start', { turn: 1, step: 1 }],
    ['step/end', { turn: 1, step: 1 }], ['turn/end', { turn: 1, reason: { kind: 'completed' } }],
  ]) {
    session.append(kind, data);
    boundaries.push(structuredClone(agents.turnBoundaryOf(session)));
  }
  assert.deepEqual(boundaries, [
    { openTurnStartSeq: null, lastStepStartSeq: null, lastStepBoundary: null, lastTurn: 0 },
    { openTurnStartSeq: 0, lastStepStartSeq: null, lastStepBoundary: null, lastTurn: 1 },
    { openTurnStartSeq: 0, lastStepStartSeq: 1, lastStepBoundary: { kind: 'start', seq: 1 }, lastTurn: 1 },
    { openTurnStartSeq: 0, lastStepStartSeq: 1, lastStepBoundary: { kind: 'end', seq: 2 }, lastTurn: 1 },
    { openTurnStartSeq: null, lastStepStartSeq: 1, lastStepBoundary: { kind: 'end', seq: 2 }, lastTurn: 1 },
  ]);

  await assert.rejects(agents.create({}), /no agent factory registered/);
  await assert.rejects(agents.resume({}), /no agent factory registered/);
  const events = [];
  const stopped = [];
  const agent = { id, session, ctx: context, status: 'running', cancel: reason => stopped.push(reason) };
  context.on('agent/created', payload => {
    assert.equal(agents.get(id), agent);
    assert.equal(payload.agent, agent);
    events.push(['created', payload.source]);
  });
  context.on('agent/disposed', payload => {
    assert.equal(agents.get(id), undefined);
    assert.equal(payload.agent, agent);
    events.push(['disposed']);
  });
  const detach = await agents.register(agent);
  assert.equal(agents.get(id), agent);
  assert.deepEqual(agents.list(), [agent]);
  assert.throws(() => agents.enter(agent), /already registered/);
  assert.throws(() => agents.enter({ ...agent, id: SessionId('different') }), /does not match session id/);
  const activity = () => context.waterfall('workspace/session-activity', { sessionId: id }, () => []);
  assert.deepEqual(await activity(), [{ kind: 'turn' }]);
  context.emit('workspace/session-stop', { sessionId: id });
  assert.deepEqual(stopped, [{ kind: 'user' }]);
  agent.status = 'idle';
  assert.deepEqual(await activity(), []);

  assert.equal(agents.currentInitiator(), undefined);
  await agents.withInitiator(agent, async () => {
    await Promise.resolve();
    assert.equal(agents.requireInitiator(), agent);
    assert.equal(agents.withoutInitiator(() => agents.currentInitiator()), undefined);
    assert.equal(agents.requireInitiator(), agent);
  });
  assert.equal(agents.currentInitiator(), undefined);
  await detach();
  await detach();
  assert.deepEqual(agents.list(), []);
  assert.deepEqual(events, [['created', 'startup'], ['disposed']]);

  await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, boundaries, events,
    factoryRequired: true, registersLiveAgentBySessionId: true, duplicateAndMismatchedIdentityRejected: true,
    runningArchiveStopOnly: true, asyncInitiatorAndClearing: true, disposalIsSingleShot: true,
  }, null, 2) + '\n');
} finally {
  await context.fiber.dispose();
}
