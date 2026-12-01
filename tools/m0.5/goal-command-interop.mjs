import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { completedTextHistory, withDshHistory } from './session-history-fixture.mjs';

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
const [{ Context }, { Session, SessionId }, { default: Projections }, { default: Agents },
  { default: Goals, foldGoal }, { default: Commands }, commandGoal] = await Promise.all([
  load('cordis', '4.1.0'), load('dsh-session'), load('dsh-session-projection'), load('dsh-agent'),
  load('dsh-goal'), load('dsh-commands'), load('dsh-command-goal'),
]);
const root = await mkdtemp(join(tmpdir(), 'dshr-goal-command-'));
const data = join(root, 'sessions'), workspace = join(root, 'workspace'), home = join(root, 'home');
await mkdir(workspace);
const sessionId = 'goal-fixture';
const profile = join(root, 'profile.json'), patch = join(root, 'goal.yml');
const model = join(root, 'offline.json');
await writeFile(model, '[{"text":["fixture completed"]}]');
await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home, patches: [patch] } }));
const maxRounds = 2;
const setPatch = (patches = []) => writeFile(patch, JSON.stringify([{ id: 'goal', config: { defaultMaxGoalRounds: maxRounds } }, ...patches]));
await setPatch();
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => [
  'path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata',
].includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });
const nativeEnv = Object.fromEntries(Object.entries(env).filter(([key]) => key.toLowerCase() !== 'path'));
nativeEnv.Path = '';

function invoke(args, exit = 0, environment = env) {
  const result = spawnSync(cli, args, { cwd: workspace, env: environment, encoding: 'utf8', timeout: 25000 });
  assert.ifError(result.error);
  assert.equal(result.status, exit, result.stderr + '\n' + result.stdout);
  return result;
}
const command = (line, exit = 0, flags = []) => JSON.parse(invoke(['run', '--profile', profile, '--session', sessionId,
  '--json', ...flags, '--', line], exit).stdout);
const withHandle = (mode, use) => withDshHistory(install, data, 'zstd', async store => {
  const handle = await store.open(sessionId, mode);
  try { return await use(handle); } finally { await handle.close(); }
});
const log = () => withHandle('read', async handle => (await handle.read()).events);
const projection = async () => foldGoal(await log());
const ref = ({ id, revision }) => ({ id, revision });
async function original(use) {
  await withHandle('write', async handle => {
    const { events } = await handle.read();
    const context = new Context();
    try {
      await context.plugin(Projections);
      await context.plugin(Agents);
      await context.plugin(Goals, { defaultMaxGoalRounds: maxRounds });
      await context.plugin(Commands);
      await context.plugin(commandGoal);
      const session = Session.fromRestore(SessionId(sessionId), events, handle.header, handle.inheritedEventCount, 'detached');
      const agent = { id: sessionId, ctx: context, session, status: 'idle' };
      const detach = await context.agents.register(agent);
      try {
        const start = session.seq;
        await use(context, agent);
        const newEvents = session.snapshotEvents(start).map((event, offset) => ({ ...event, seq: events.length + offset }));
        if (newEvents.length) await handle.append(newEvents);
        await handle.flush();
      } finally {
        await detach();
      }
    } finally {
      await context.fiber.dispose();
    }
  });
}

async function recordOriginalRound(round, turn, goal) {
  await withHandle('write', async handle => {
    const { events } = await handle.read();
    const end = events.at(-1);
    const next = completedTextHistory(1).map((record, i) => ({ ...record, seq: events.length + i, time: end.time + i + 1,
      data: record.data.turn === undefined ? { ...record.data } : { ...record.data, turn } }));
    next[2].data.id = 'goal-round-' + round;
    next[2].data.source = { kind: 'goal', goalId: goal.id, revision: goal.revision, round };
    next[3].data.message.id = 'goal-round-response-' + round;
    await handle.append(next);
    await handle.flush();
  });
}

invoke(['run', '--data-dir', data, '--session', sessionId, '--script', model, '--', 'Seed goal session.'], 0, nativeEnv);
const seeded = await log();
assert.match(command('/goal').text, /^No goal is currently set\./);
assert.equal(command('/goal pause', 1).kind, 'error');
assert.equal(command('/goal edit', 1).kind, 'error');
const objective = '完成状态互操作夹具';
const created = command('/goal  \ufeff' + objective);
assert.match(created.text, /Status: active/);
assert.match(created.text, /Rounds: 0\/2/);
const createdEvents = await log();
const creation = createdEvents.find(event => event.type === 'command/run' && event.data.commandId === created.commandId);
assert.equal(creation.data.args, '  \ufeff' + objective);
const goal = (await projection()).goal;
assert.equal(goal.objective, objective);
assert.equal(goal.revision, 1);
assert.equal(command('/goal different objective', 1).kind, 'error');
assert.match(command('/goal').text, /Activation: disarmed/);

await original(async (ctx, agent) => {
  const current = ctx.goals.get(agent);
  assert.deepEqual(ref(current), ref(goal));
  assert.equal(current.activation, 'disarmed');
  const result = await ctx.commands.execute(agent, '/goal pause', [], new AbortController().signal);
  assert.equal(result.result.kind, 'success');
  assert.equal(ctx.goals.get(agent).phase, 'paused');
});
assert.match(command('/goal').text, /Status: paused/);
assert.match(command('/goal RESUME', 0, ['--persistence', 'dsh']).text, /Status: active/);
const resumed = (await projection()).goal;
assert.equal(resumed.revision, 3);
await recordOriginalRound(1, 2, resumed);
assert.match(command('/goal EDIT\u3000第二个目标').text, /Rounds: 1\/2/);
const edited = (await projection()).goal;
assert.equal(edited.revision, 4);
assert.equal(edited.objective, '第二个目标');
await recordOriginalRound(2, 3, edited);
assert.match(command('/goal').text, /Rounds: 2\/2/);
assert.equal(command('/goal resume', 1).kind, 'error');

await original(async (ctx, agent) => {
  const current = ctx.goals.get(agent);
  assert.equal(current.roundsStarted, 2);
  assert.throws(() => ctx.goals.complete(agent, ref(resumed)), error => error.code === 'GOAL_STALE_REVISION');
  assert.equal(ctx.goals.complete(agent, ref(current)).phase, 'complete');
});
assert.match(command('/goal').text, /Status: complete/);
assert.equal(command('/goal resume', 1).kind, 'error');
assert.match(command('/goal edit 替换已完成目标').text, /Goal created/);
const replacement = (await projection()).goal;
assert.notEqual(replacement.id, goal.id);
assert.equal(replacement.revision, 1);
assert.equal(command('/goal clear').text, 'Goal cleared.');
assert.equal(command('/goal clear').text, 'No goal to clear.');
const afterClear = await log();
assert.equal(foldGoal(afterClear).goal, undefined);
assert.deepEqual(afterClear.slice(0, seeded.length), seeded);
assert.equal(afterClear.filter(event => event.type === 'turn/start').length, 3);
assert.deepEqual(afterClear.filter(event => event.type === 'goal/change').map(event => event.data.operation),
  ['create', 'pause', 'resume', 'edit', 'complete', 'create', 'clear']);
invoke(['run', '--profile', profile, '--session', sessionId, '--cancel-after-ms', '0', '--', '/goal create after cancellation'], 130);
assert.deepEqual(await log(), afterClear);
await setPatch([{ id: 'command-goal', disabled: true }]);
assert.match(invoke(['run', '--profile', profile, '--session', sessionId, '--', '/goal'], 1).stderr, /command-goal/);
assert.deepEqual(await log(), afterClear);

await writeFile(report, JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), maxRounds,
  matchesOriginalGoalProjection: true, durableLifecycle: ['create', 'pause', 'resume', 'edit', 'complete', 'create', 'clear'],
  originalCommandPausesRustGoal: true, originalCompletesRustGoal: true, staleRevisionRejected: true,
  rustResumesWithOriginalPersistence: true, goalRoundCountsSurviveEditAndRestart: true, exhaustedResumeRejected: true,
  freshLifeDisarms: true, commandsDoNotOpenTurns: true, rawArgumentPreserved: true, cancelAndDisabledLeaveLogUnchanged: true,
}, null, 2) + '\n');
