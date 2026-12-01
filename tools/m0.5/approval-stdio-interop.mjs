import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rename, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';
import { withDshHistory } from './session-history-fixture.mjs';

const [installation, executable, output] = process.argv.slice(2);
assert.ok(installation && executable && output);
const [install, cli] = [resolve(installation), resolve(executable)];
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-user-approval', 'dsh-sandbox']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const scratch = await mkdtemp(join(tmpdir(), 'dshr-approval-stdio-'));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: join(scratch, 'home'), DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });

async function originalService() {
  const load = name => import(pathToFileURL(require.resolve('@deepseek-ai/' + name)));
  const [{ Context }, { default: Approval }] = await Promise.all([
    load('cordis'), load('dsh-user-approval'),
  ]);
  const context = new Context();
  const events = [];
  let policy;
  let onRequest;
  try {
    context.provide('sessionProjections', {
      async register() { return { stateOf: () => ({ turnOpen: true, policy }) }; },
    });
    await context.plugin(Approval, { policy: 'ask' });
    context.on('approval/request', request => onRequest(request));
    const agent = { session: { append: (type, data) => events.push({ type, data }) } };
    const request = { agent, toolName: 'write', callId: 'tool_fixture',
      reason: 'escalate sandbox to workspace-write: Write only the synthetic file.' };
    async function check(wanted, run) {
      const start = events.length;
      assert.equal(await run(), wanted);
      const [asked, decided] = events.slice(start);
      assert.equal(events.length, start + 2);
      assert.equal(asked.type, 'approval/asked');
      assert.equal(asked.data.reason, request.reason);
      assert.equal(asked.data.callId, request.callId);
      assert.deepEqual(decided, { type: 'approval/decided', data: { id: asked.data.id, outcome: wanted } });
    }
    for (const decision of ['allowed-once', 'rejected']) {
      onRequest = () => Promise.resolve(decision);
      await check(decision, () => context.approval.request(request));
    }
    policy = 'never';
    let unexpected = false;
    onRequest = () => { unexpected = true; return Promise.resolve('allowed-once'); };
    await check('rejected', () => context.approval.request(request));
    assert.equal(unexpected, false);
    policy = 'ask';
    const abort = new AbortController();
    let replyLate;
    let dispatch;
    const dispatched = new Promise(resolve => { dispatch = resolve; });
    onRequest = () => new Promise(resolve => { replyLate = resolve; dispatch(); });
    await check('cancelled', async () => {
      const pending = context.approval.request({ ...request, signal: abort.signal });
      await dispatched;
      abort.abort();
      replyLate('allowed-once');
      return pending;
    });
    return { allowOnce: true, rejected: true, neverSkipsResponder: true, lateApprovalCancelled: true };
  } finally {
    await context.fiber.dispose();
  }
}

const plain = (tool = 'write', path = 'sample.txt') => ({
  name: tool, arguments: tool === 'edit'
    ? { file_path: path, old_string: 'before', new_string: 'after' }
    : { file_path: path, content: 'after' },
});
const wider = (...args) => {
  const call = plain(...args);
  return { ...call, arguments: { ...call.arguments, sandbox_permissions: 'workspace-write',
    justification: 'Write only the synthetic file.' } };
};

async function readOriginal(data, id) {
  return withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
}

async function trial({
  label, backend = 'rust', headless = true, steps = [{ calls: [wider()] }],
  answers = [], outcomes = [], codes = [], result = 'before', timeout, policy = 'ask',
  moveDirectory = false, outside = false,
}) {
  const root = join(scratch, label);
  const workspace = join(root, 'workspace');
  const data = join(root, 'sessions');
  const file = join(workspace, 'sample.txt');
  const script = join(root, 'model.json');
  await mkdir(workspace, { recursive: true });
  await writeFile(file, 'before');
  if (moveDirectory) {
    await mkdir(join(workspace, 'child'));
    await writeFile(join(workspace, 'child', 'sample.txt'), 'before');
  }
  if (outside) await writeFile(join(root, 'outside.txt'), 'untouched');
  await writeFile(script, JSON.stringify([...steps, { text: ['Approval fixture completed.'] }]));
  const args = [headless ? 'headless' : 'run', '--data-dir', data,
    ...(headless ? [] : ['--session', 'approval-fixture']),
    '--workspace', workspace, '--script', script, '--permission-mode', 'read-only',
    '--approval-policy', policy, '--approval-stdio', '--json',
    '--allow-tool', 'write', '--allow-tool', 'edit', '--allow-tool', 'working_directory',
    '--mutation-backend', backend, ...(backend === 'dsh' ? ['--dsh-install', install] : []),
    ...(timeout ? ['--cancel-after-ms', String(timeout)] : []), '--', 'Run the isolated approval fixture.'];
  const child = spawn(cli, args, { cwd: workspace, env, timeout: 15000, stdio: ['pipe', 'pipe', 'pipe'] });
  const exit = once(child, 'close');
  child.stdin.on('error', error => { if (error.code !== 'EPIPE') child.kill(); });
  let stderr = '';
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const requests = [];
  let id = headless ? undefined : 'approval-fixture';
  let lastPrompt;
  const respond = reply => child.stdin.write(JSON.stringify(reply) + '\n');
  try {
    for await (const line of createInterface({ input: child.stdout })) {
      const record = JSON.parse(line);
      if (record.type === 'session') id = record.sessionId;
      if (record.type !== 'approval_request') continue;
      assert.equal(record.sessionId, id);
      assert.equal(record.mode, 'workspace-write');
      assert.equal(record.path, join(workspace, ...(moveDirectory ? ['child'] : []), 'sample.txt'));
      assert.equal(record.justification, 'Write only the synthetic file.');
      assert.match(record.id, /^[0-9a-f-]{36}$/i);
      const action = answers[requests.length];
      assert.ok(action, label);
      requests.push(record);
      if (requests.length === 1) assert.equal(await readFile(file, 'utf8'), 'before', label);
      if (moveDirectory) await rename(join(workspace, 'child'), join(workspace, 'moved'));
      if (action === 'disconnect') child.stdin.end();
      else if (action === 'malformed') child.stdin.write('not a reply\n');
      else if (action !== 'wait') {
        if (lastPrompt) respond({ id: lastPrompt, decision: 'allow-once' });
        respond({ id: record.id, decision: action });
      }
      lastPrompt = record.id;
    }
  } catch (error) {
    child.kill();
    throw error;
  } finally {
    child.stdin.end();
  }
  const [status, signal] = await exit;
  assert.equal(status, timeout ? (headless ? 1 : 130) : 0, label + ' ' + signal + '\n' + stderr);
  assert.equal(requests.length, answers.length, label);
  assert.equal(await readFile(file, 'utf8'), result, label);
  if (moveDirectory) assert.equal(await readFile(join(workspace, 'moved', 'sample.txt'), 'utf8'), 'before');
  if (outside) assert.equal(await readFile(join(root, 'outside.txt'), 'utf8'), 'untouched');
  assert.ok(id);
  const readback = spawnSync(cli, ['history', '--data-dir', data, '--session', id],
    { cwd: workspace, env, encoding: 'utf8', timeout: 5000 });
  assert.ifError(readback.error);
  assert.equal(readback.status, 0, readback.stderr);
  const events = JSON.parse(readback.stdout).events;
  assert.deepEqual(await readOriginal(data, id), events);
  const asked = events.filter(event => event.type === 'approval/asked');
  const decided = events.filter(event => event.type === 'approval/decided');
  assert.equal(asked.length, outcomes.length);
  assert.deepEqual(decided.map(event => event.data.outcome), outcomes, label);
  assert.equal(events.filter(event => event.type === 'sandbox/mode').at(-1)?.data.mode, 'read-only');
  const results = events.filter(event => event.type === 'tool/result');
  assert.deepEqual(results.map(event => event.data.error?.code ?? null), codes, label);
  for (const [i, event] of asked.entries()) {
    const settle = decided[i];
    const exact = results.find(result => result.data.message.toolCallId === event.data.callId);
    const dispatch = events.find(candidate =>
      candidate.type === 'tool/call' && candidate.data.callId === event.data.callId);
    assert.equal(settle.data.id, event.data.id);
    assert.ok(dispatch.seq < event.seq && event.seq < settle.seq && settle.seq < exact.seq);
    if (requests[i]) {
      assert.equal(event.data.id, requests[i].id);
      assert.equal(event.data.callId, requests[i].callId);
    }
  }
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  assert.equal(workers, Number(backend === 'dsh' && result === 'after'), label);
  return { label, backend, headless, outcomes, resultCodes: codes,
    displayedRequests: requests.length, finalFile: result, officialReadback: true, workers };
}

const evidence = {
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
  cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  originalApprovalService: await originalService(), cases: [],
};
for (const sample of [
  { label: 'allow-once-replay-denied', result: 'after',
    steps: [{ calls: [wider()] }, { calls: [wider()] }, { calls: [plain()] }],
    answers: ['allow-once', 'rejected'], outcomes: ['allowed-once', 'rejected'],
    codes: [null, 'SANDBOX_ESCALATION_REJECTED', 'FS_SANDBOX_DENIED'] },
  { label: 'allow-original-edit', backend: 'dsh', result: 'after',
    steps: [{ calls: [wider('edit')] }], answers: ['allow-once'], outcomes: ['allowed-once'], codes: [null] },
  { label: 'caller-disconnected', answers: ['disconnect'], outcomes: ['unavailable'],
    codes: ['SANDBOX_ESCALATION_UNAVAILABLE'] },
  { label: 'caller-cancelled', answers: ['cancelled'], outcomes: ['cancelled'],
    codes: ['SANDBOX_ESCALATION_CANCELLED'] },
  { label: 'turn-timeout', headless: false, timeout: 1100, answers: ['wait'], outcomes: ['cancelled'],
    codes: ['SANDBOX_ESCALATION_CANCELLED'] },
  { label: 'invalid-reply', answers: ['malformed'], outcomes: ['unavailable'],
    codes: ['SANDBOX_ESCALATION_UNAVAILABLE'] },
  { label: 'never-skips-answerer', policy: 'never', outcomes: ['rejected'],
    codes: ['SANDBOX_ESCALATION_REJECTED'] },
  { label: 'outside-workspace', outside: true, steps: [{ calls: [wider('write', '../outside.txt')] }],
    codes: ['FS_SANDBOX_DENIED'] },
  { label: 'directory-moved-while-waiting', moveDirectory: true,
    steps: [{ calls: [{ name: 'working_directory', arguments: { cd: 'child' } }] },
      { calls: [wider('edit')] }],
    answers: ['allow-once'], outcomes: ['allowed-once'], codes: [null, 'FS_STALE_VERSION'] },
]) {
  evidence.cases.push(await trial(sample));
}
await writeFile(resolve(output), JSON.stringify(evidence, null, 2) + '\n');
console.log(JSON.stringify(evidence));
