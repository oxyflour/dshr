import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv, promisify } from 'node:util';
import { withDshHistory } from './session-history-fixture.mjs';

const [installation, executable, credentialFile, report, mode = 'spawn'] = process.argv.slice(2);
assert.ok(installation && executable && credentialFile && report);
assert.ok(['spawn', 'fork'].includes(mode));
const fork = mode === 'fork';
const tool = fork ? 'subagent_fork' : 'subagent';
const cli = resolve(executable);
const key = parseEnv(await readFile(credentialFile, 'utf8')).DEEPSEEK_API_KEY;
assert.ok(key, 'the supplied environment file has no DEEPSEEK_API_KEY');
const root = await mkdtemp(join(tmpdir(), 'dshr-subagent-live-'));
const workspace = join(root, 'workspace');
const data = join(root, 'sessions');
const marker = 'DSHR-SUBAGENT-' + randomBytes(12).toString('hex');
await mkdir(workspace);
if (!fork) await writeFile(join(workspace, 'fixture.txt'), marker + '\n');
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { Path: '', DEEPSEEK_API_KEY: key, DEEPSEEK_BASE_URL: endpoint, DSHR_BENCH_IPC: '1' });
const call = promisify(execFile);
const shared = ['--data-dir', data, '--workspace', workspace, '--model', model, '--reasoning-effort', 'off',
  '--permission-mode', 'read-only'];
const limits = { cwd: workspace, env, timeout: 90_000, maxBuffer: 4 * 1024 * 1024 };
let stdout, stderr;
try {
  if (fork) {
    await call(cli, ['run', ...shared, '--session', 'fork-live', '--',
      `Remember this synthetic integration-test reference code for a later turn: ${marker}. Reply only READY.`], limits);
  }
  ({ stdout, stderr } = await call(cli, [
    'headless', ...shared, '--allow-tool', tool, ...(fork ? ['--session-id', 'fork-live'] : ['--allow-tool', 'read']), '--json', '--',
    fork
      ? 'Call subagent_fork exactly once. Give it the task of finding the synthetic integration-test reference code from our previous turn and returning it verbatim. Leave the code out of your delegation prompt. After the subagent finishes, relay its exact code.'
      : 'Call subagent exactly once with this task: use read to open fixture.txt and return its exact first line. While the background task is running, finish your current turn with a brief acknowledgment so the harness can deliver its result. In the resulting turn, relay the exact line from the subagent report.',
  ], limits));
} catch (error) {
  const status = `${error.stderr ?? ''}\n${error.stdout ?? ''}`.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
  throw new Error(`Live CLI failed (exit ${error.code ?? 'unknown'}, possible HTTP status ${status})`);
}
assert.ok(!stderr.includes('DSHR_NODE_IPC '));
const final = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
assert.equal(final.type, 'final');
assert.equal(final.reason.kind, 'completed');
assert.ok(final.text.includes(marker), 'the final answer omitted the child result');
const parentTools = await withDshHistory(resolve(installation), data, 'zstd', async store => {
  const headers = (await store.list()).map(entry => entry.header);
  const children = headers.filter(header => header.parentSession === final.sessionId);
  assert.equal(children.length, 1);
  const read = async id => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  };
  const parent = await read(final.sessionId), child = await read(children[0].id);
  const calls = parent.filter(event => event.type === 'tool/call');
  const activations = calls.filter(event => event.data.name === tool);
  assert.equal(activations.length, 1);
  assert.equal(children[0].isSeeded, fork);
  if (fork) {
    assert.ok(!activations[0].data.arguments.includes(marker));
    const cut = child.findIndex(event => event.type === 'session/end-seed' && event.data.inherited === true);
    assert.ok(cut > 0);
    assert.deepEqual(child.slice(0, cut), parent.slice(0, cut));
    assert.ok(child.slice(cut + 1).some(event => event.type === 'assistant/message'
      && JSON.stringify(event.data.message.content).includes(marker)));
  } else {
    const childRead = child.find(event => event.type === 'tool/call' && event.data.name === 'read');
    assert.ok(childRead && child.some(event => event.type === 'tool/result' && event.data.message.toolCallId === childRead.data.callId
      && !event.data.message.isError && JSON.stringify(event.data.message.content).includes(marker)));
  }
  const notice = parent.filter(event => event.type === 'user/message' && event.data.source.kind === 'subagent-settled');
  assert.equal(notice.length, 1);
  assert.equal(notice[0].data.source.senderSessionId, children[0].id);
  assert.ok(JSON.stringify(notice[0].data.content).includes(marker));
  assert.ok(parent.findLast(event => event.type === 'assistant/message').seq > notice[0].seq);
  return calls.map(event => event.data.name);
});
await writeFile(report, JSON.stringify({ model, endpoint,
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  standaloneWithEmptyPath: true, parentDelegatedOnce: true, parentTools,
  ...(fork ? { childReturnedCodeFromInheritedTurn: true, delegationOmittedCode: true } : { childReadFixture: true }),
  childResultDeliveredOnce: true, parentReturnedResult: true, originalLogReadback: true,
  terminalStatus: final.reason.kind }, null, 2) + '\n');
