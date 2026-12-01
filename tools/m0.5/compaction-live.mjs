import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { completedTextHistory, historyTime, withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg && report, 'pass the pinned installation, Rust CLI, and report path');
const [install, cli] = [resolve(installArg), resolve(cliArg)];
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, '0.2.2-rc.5');
const key = process.env.DEEPSEEK_API_KEY;
assert.ok(key, 'set DEEPSEEK_API_KEY in the current environment');
const model = 'deepseek-flash';
const endpoint = 'https://api.deepseek.com/anthropic';
const session = 'native-compaction-live';
const turns = 18;
const root = await mkdtemp(join(resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir()), 'native-compaction-live-'));
const workspace = join(root, 'workspace');
const data = join(root, 'data');
await mkdir(workspace);

const events = completedTextHistory(turns);
events.splice(2, 0,
  { type: 'system/message', surfaceOp: 'append', data: { turn: 1, step: 1,
    message: { role: 'system', id: 'head', source: { kind: 'system-prompt' }, content: [
      { type: 'text', text: 'This conversation contains synthetic material for a CLI demonstration.' }] } } },
  { type: 'request/header', data: { reason: 'initial', header: { config: {
    provider: 'deepseek-official', model, maxTokens: 256, reasoningEffort: 'off' },
    adapterDefaults: { maxTokens: true, reasoningEffort: true } } } },
  { type: 'request/context', data: { provider: 'deepseek-official', model, contextWindow: 1048576, systemPromptUpdate: 'in-history' } });
events.forEach((event, seq) => Object.assign(event, { seq, time: historyTime + seq }));
await withDshHistory(install, data, 'zstd', store => writeHistory(store, session, workspace, events));

const policy = { thresholdRatio: 0.001, headroomTokens: 8192, retainTokens: 128, maxTokens: 2048, compactionRetries: 0 };
const patch = join(root, 'profile.patch.yml');
await writeFile(patch, JSON.stringify([
  { id: 'agent-instructions', disabled: true }, { id: 'session-title-llm', disabled: true },
  { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off', maxTokens: 256 } },
  { id: 'compaction-basic', config: policy },
]));
const profile = join(root, 'profile.json');
await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home: join(root, 'home'), patches: [patch] } }));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { Path: '', DSHR_BENCH_IPC: '1', DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents') });

function invoke(args, live = false) {
  const child = spawnSync(cli, args, { cwd: workspace, env: live ? { ...env, DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: key } : env,
    encoding: 'utf8', timeout: 80_000, maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(child.error);
  if (child.status !== 0) {
    const status = child.stderr.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
    throw new Error(`${args[0]} returned exit ${child.status}; possible HTTP status ${status}`);
  }
  if (child.stderr.includes('DSHR_NODE_IPC ')) throw new Error('unexpected Node worker');
  return child.stdout;
}

const expected = 'DSHR-CHECKPOINT-OK';
const answer = invoke(['run', '--profile', profile, '--session', session, '--workspace', workspace, '--model', model,
  '--', `For this CLI demonstration, reply with ${expected} only.`], true);
assert.ok(answer.includes(expected), 'final model response omitted the fixture marker');
const saved = JSON.parse(invoke(['history', '--data-dir', data, '--session', session])).events;
const added = saved.slice(events.length);
assert.deepEqual(saved.slice(0, events.length), events);
assert.deepEqual(added.filter(event => event.type.startsWith('compaction/')).map(event => event.type),
  ['compaction/start', 'compaction/summary', 'compaction/end']);
const summary = added.find(event => event.type === 'compaction/summary');
const following = added.find(event => event.type === 'assistant/message');
assert.ok(summary.data.usage?.totalTokens > 0 && following.data.usage?.totalTokens > 0);
assert.ok(added.some(event => event.data.source?.kind === 'compact-checkpoint'));
assert.equal(added.at(-1).data.reason.kind, 'completed');
const evidence = { model, endpoint, pinnedUpstream: '0.2.2-rc.5', fixtureTurns: turns, summaryMaxTokens: policy.maxTokens,
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  summaryUsage: summary.data.usage, followingUsage: following.data.usage,
  compactedMessages: summary.data.shadowedSeqs.length, providerFinishedBothRequests: true,
  durableCheckpointVerified: true, workers: 0 };
const output = JSON.stringify(evidence, null, 2) + '\n';
await writeFile(resolve(report), output);
console.log(output);
