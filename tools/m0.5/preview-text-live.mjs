import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv } from 'node:util';

import { withDshHistory } from './session-history-fixture.mjs';

const [installation, executable, envFile, report] = process.argv.slice(2);
assert.ok(report, 'pass the locked DSH installation, unpacked CLI, DeepSeek env file and output report');
const cli = resolve(executable);
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const scratch = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(scratch, { recursive: true });
const root = await mkdtemp(join(scratch, 'dshr-preview-text-'));
const workspace = join(root, 'workspace');
await mkdir(workspace);
const data = join(root, 'sessions');
const session = 'preview-text-live';
const text = `DSHR-${randomBytes(5).toString('hex').toUpperCase()}`;
const key = parseEnv(await readFile(envFile, 'utf8')).DEEPSEEK_API_KEY;
assert.ok(key, 'DEEPSEEK_API_KEY is missing from the supplied env file');

const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['systemroot', 'windir', 'comspec', 'temp', 'tmp', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { Path: '', USERPROFILE: root, HOME: root, DSH_HOME: join(root, 'home'),
  DSH_AGENTS_HOME: join(root, 'agents'), DSHR_BENCH_IPC: '1' });
const sessionArgs = ['--data-dir', data, '--session', session];

function turn(prompt, number, expected) {
  const start = performance.now();
  const child = spawnSync(cli, ['run', ...sessionArgs, '--workspace', workspace, '--json',
    '--model', model, '--reasoning-effort', 'off', '--', prompt], {
    cwd: workspace, env: { ...env, DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: key },
    encoding: 'utf8', timeout: 30_000, maxBuffer: 1024 * 1024,
  });
  const ms = performance.now() - start;
  if (child.error) throw new Error(`turn ${number} could not complete (${child.error.code})`);
  if (child.status !== 0) {
    const status = child.stderr.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
    throw new Error(`turn ${number} returned exit ${child.status}; possible HTTP status ${status}`);
  }
  assert.ok(!child.stderr.includes('DSHR_NODE_IPC '), 'unexpected compatibility worker');
  const rows = child.stdout.trim().split('\n').map(line => JSON.parse(line));
  const chunks = rows.filter(row => row.type === 'text');
  const events = rows.filter(row => row.type === 'committed').map(row => row.event);
  assert.ok(chunks.map(row => row.text).join('').trim() === expected, `unexpected reply for turn ${number}`);
  assert.equal(events.find(event => event.type === 'turn/start')?.data.turn, number);
  assert.deepEqual(events.at(-1)?.data.reason, { kind: 'completed' });
  assert.ok(events.every(event => event.type !== 'tool/call'), 'unexpected tool call');
  const usage = events.find(event => event.type === 'assistant/message')?.data.usage;
  assert.ok(usage?.inputTokens > 0 && usage.outputTokens > 0, 'missing provider token usage');
  return { events, ms, chunks: chunks.length, usage };
}

const first = turn(`Remember this synthetic verification code: ${text}. Reply with READY only.`, 1, 'READY');
const second = turn('Reply with the exact verification code from the earlier user message. Return only the code.', 2, text);
await withDshHistory(installation, data, 'zstd', async store => {
  const handle = await store.open(session, 'read');
  try {
    assert.deepEqual((await handle.read()).events, [...first.events, ...second.events]);
  } finally {
    await handle.close();
  }
});

const evidence = { endpoint, model, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  scope: 'plain synthetic text in an empty workspace with no tool permissions',
  twoSeparateCliProcesses: true, streamedExactReplies: true, restartedWithSameSession: true,
  originalPersistenceReadBack: true, workers: 0,
  turns: [first, second].map(({ ms, chunks, usage, events }) => ({ ms, chunks, usage, events: events.length })) };
await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
