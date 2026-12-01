import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installation, report, executable, mode = 'standing'] = process.argv.slice(2);
assert.ok(installation && report, 'pass the pinned DSH installation, evidence path, and optional DSHR executable');
assert.ok(['standing', 'preset'].includes(mode));
const install = resolve(installation);
const cli = executable && executable !== 'stock' ? resolve(executable) : undefined;
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const pkg of ['dsh', 'dsh-headless', 'dsh-permission-presets', 'dsh-user-approval', 'dsh-fs-sandbox']) {
  assert.equal(require('@deepseek-ai/' + pkg + '/package.json').version, version);
}

const scratch = await mkdtemp(join(tmpdir(), 'dshr-permission-baseline-'));
const workspace = join(scratch, 'workspace');
const data = join(scratch, 'sessions');
const patch = join(scratch, 'baseline.patch.yml');
const readOnlyPatch = join(scratch, 'readonly.patch.yml');
const readOnlyProfile = join(scratch, 'readonly.json');
const presetProfiles = {};
const relative = 'fixture.txt';
const output = join(workspace, relative);
await mkdir(workspace);
await writeFile(output, 'before\n');
await writeFile(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true },
  { id: 'agent-instructions', disabled: true },
  { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  { id: 'llm-deepseek', config: { reasoningEffort: 'off' } },
]));
await writeFile(readOnlyPatch, JSON.stringify([
  { id: 'sandbox-policy', config: { mode: 'read-only' } },
]));
await writeFile(readOnlyProfile, JSON.stringify({
  dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home: join(scratch, 'home'), patches: [patch, readOnlyPatch] },
}));
if (mode === 'preset') {
  const presets = {
    'z-locked': { sandbox: 'read-only', approval: 'never', name: 'Read and view' },
    'a-locked': { sandbox: 'read-only', approval: 'never' },
    'z-review': { sandbox: 'workspace-write', approval: 'ask' },
    'a-review': { sandbox: 'workspace-write', approval: 'ask' },
    'quiet-write': { sandbox: 'workspace-write', approval: 'never' },
    'read-only': { sandbox: 'read-only', approval: 'ask' },
  };
  const numbered = `
- id: permission
  config:
    presets:
      '12': &review { sandbox: workspace-write, approval: ask }
      '2': *review
      z-review: *review
`;
  for (const [variant, defaultPreset] of [['pinned', 'z-locked'], ['changed', 'z-review'], ['inferred'], ['numbered']]) {
    const overlay = join(scratch, variant + '.patch.yml');
    const profile = join(scratch, variant + '.json');
    await writeFile(overlay, variant === 'numbered' ? numbered
      : JSON.stringify([{ id: 'permission', config: { presets, defaultPreset } }]));
    await writeFile(profile, JSON.stringify({
      dataDir: data, dshInstall: install,
      dshProfile: { name: 'headless', home: join(scratch, 'home'), patches: [patch, overlay] },
    }));
    presetProfiles[variant] = { overlay, profile };
  }
}

let active;
const server = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    req.setEncoding('utf8');
    let raw = '';
    for await (const piece of req) raw += piece;
    const input = JSON.parse(raw);
    const { call, task } = active;
    const result = input.messages.flatMap(message => message.content)
      .find(block => block.type === 'tool_result' && block.tool_use_id === call.id);
    const advertised = input.tools?.some(tool => tool.name === call.name) ?? false;
    // The fixture issues one tool call per turn. Earlier results remain in
    // the real request and are excluded from the response generator's counter.
    const inputForFixture = result ? input : {
      ...input,
      messages: input.messages.map(message => ({
        ...message, content: message.content.filter(block => block.type !== 'tool_result'),
      })),
    };
    const response = messagesAnswer(inputForFixture, result ? 'text' : [call], workspace, false, task);
    if (!result) active.advertised = advertised;
    active.requests.push(result ?? null);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    active.errors.push(error.message);
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(key.toLowerCase())));
Object.assign(env, {
  DSH_HOME: join(scratch, 'home'),
  DSH_AGENTS_HOME: join(scratch, 'agents'),
  DSH_TELEMETRY_MODE: 'DISABLED',
  DSHR_BENCH_IPC: '1',
  DEEPSEEK_API_KEY: fixtureKey,
  DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port,
});

async function stockHistory(id, root = data) {
  return withDshHistory(install, root, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
}

async function run({
  label, preset, policy, allow, backend, escalation, source, tool = 'write', variant, expected,
}, previous) {
  const task = 'Test file write using the ' + label + ' permission fixture.';
  const next = label + '\n';
  const before = await readFile(output, 'utf8');
  const justification = 'Write the isolated fixture for this test.';
  const argsForTool = tool === 'edit'
    ? { file_path: relative, old_string: before, new_string: next }
    : { file_path: relative, content: next };
  if (escalation) {
    argsForTool.sandbox_permissions = 'workspace-write';
    argsForTool.justification = justification;
  }
  const call = { name: tool, id: 'tool_fixture_' + label.replaceAll('-', '_'),
    args: argsForTool, property: 'file_path' };
  active = { task, call, requests: [], errors: [] };
  const entry = backend
    ? ['headless', '--data-dir', data, '--workspace', workspace, '--model', 'deepseek-flash',
      '--reasoning-effort', 'off', '--allow-tool', tool, '--mutation-backend', backend,
      ...(backend === 'dsh' ? ['--dsh-install', install] : []),
      ...(source === 'profile' ? ['--profile', readOnlyProfile] : []),
      ...(variant ? ['--profile', presetProfiles[variant].profile] : [])]
    : [join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'), '--profile', 'headless', '--patch', patch,
      ...(source === 'profile' ? ['--patch', readOnlyPatch] : []),
      ...(variant ? ['--patch', presetProfiles[variant].overlay] : [])];
  const args = [...entry, '--json', ...(previous ? ['--session-id', previous.id] : []),
    ...(preset ? ['--permission-mode', preset] : []), ...(policy ? ['--approval-policy', policy] : []),
    '--', task];
  const environment = source === 'environment' ? { ...env, DSH_PERMISSION_MODE: 'read-only' } : env;
  const child = spawn(backend ? cli : process.execPath, args, { cwd: workspace, env: environment, timeout: 55000,
    stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const [code, signal] = await once(child, 'close');
  assert.equal(code, 0, `${label} (${signal})\n${stderr}\n${active.errors.join('\n')}`);
  assert.deepEqual(active.errors, []);
  assert.equal(active.requests.length, 2);
  assert.equal(active.requests[0], null);
  const content = allow ? next : before;
  assert.equal(await readFile(output, 'utf8'), content, label + ' filesystem effect');
  assert.equal(active.requests[1].is_error === true, !allow, label);
  assert.equal(active.advertised, true);
  if (!allow && !escalation) {
    assert.match(JSON.stringify(active.requests[1].content), /file access denied under read-only mode/);
  }

  const records = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  const { sessionId: id } = records[0];
  assert.ok(id && (!previous || previous.id === id));
  assert.equal(records.at(-1).reason.kind, 'completed');
  const events = await stockHistory(id);
  const first = previous?.events.length ?? 0;
  assert.deepEqual(events.slice(0, first), previous?.events ?? []);
  const delta = events.slice(first);
  const outcome = delta.find(event => event.type === 'tool/result'
    && event.data.message.toolCallId === call.id);
  assert.ok(outcome);
  assert.equal(outcome.data.message.isError === true, !allow);
  if (!allow) {
    assert.equal(outcome.data.error?.code, escalation
      ? 'SANDBOX_ESCALATION_' + escalation.toUpperCase() : 'FS_SANDBOX_DENIED');
  }
  const permissionEvents = delta
    .filter(event => ['permission/preset', 'sandbox/mode', 'approval/policy'].includes(event.type))
    .map(({ type, data }) => ({ type, data }));
  const expectedMode = preset ?? (source ? 'read-only' : undefined);
  if (expected) {
    assert.deepEqual(permissionEvents, expected, label);
  } else if (expectedMode) {
    assert.equal(permissionEvents.findLast(event => event.type === 'permission/preset')?.data.preset, expectedMode);
    assert.equal(permissionEvents.findLast(event => event.type === 'sandbox/mode')?.data.mode, expectedMode);
  } else {
    const expected = policy ? [{ type: 'approval/policy', data: { policy } }] : [];
    assert.deepEqual(permissionEvents, expected);
  }
  if (!expected && (policy || source)) {
    assert.equal(permissionEvents.findLast(event => event.type === 'approval/policy')?.data.policy, policy ?? 'ask');
  }
  const audit = delta.filter(event => ['approval/asked', 'approval/decided'].includes(event.type));
  if (escalation) {
    assert.equal(audit.length, 2);
    const [asked, decided] = audit;
    const dispatch = delta.find(event => event.type === 'tool/call' && event.data.callId === call.id);
    assert.ok(dispatch.seq < asked.seq && asked.seq < decided.seq && decided.seq < outcome.seq);
    assert.equal(asked.type, 'approval/asked');
    assert.equal(asked.data.toolName, tool);
    assert.equal(asked.data.callId, call.id);
    assert.equal(asked.data.reason, 'escalate sandbox to workspace-write: ' + justification);
    assert.equal(decided.type, 'approval/decided');
    assert.deepEqual(decided.data, { id: asked.data.id, outcome: escalation });
  } else {
    assert.equal(audit.length, 0);
  }
  const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  if (backend) assert.equal(workers, Number(backend === 'dsh' && allow));
  return { id, events, proof: { label, ...(backend && { backend }), ...(preset && { preset }), ...(policy && { policy }),
    ...(source && { defaultSource: source }),
    ...(variant && { variant }),
    allowed: allow, tool, toolAdvertised: active.advertised, requestCount: active.requests.length,
    finalContent: content.trim(), ...(allow ? {} : { refusal: active.requests[1].content }),
    historyPrefixPreserved: true, permissionEvents, ...(escalation && { auditedOutcome: escalation }),
    ...(backend && { nodeWorkers: workers }) } };
}

const select = preset => ({ type: 'permission/preset', data: { preset } });
const sandbox = mode => ({ type: 'sandbox/mode', data: { mode } });
const approval = policy => ({ type: 'approval/policy', data: { policy } });

async function verifyPresets() {
  const cases = [];
  let previous;
  for (const sample of [
    { label: 'named-default', variant: 'pinned', allow: false,
      expected: [select('z-locked'), sandbox('read-only'), approval('never')] },
    { label: 'same-knobs-different-name', variant: 'pinned', preset: 'a-locked', allow: false,
      expected: [select('a-locked')] },
    { label: 'resume-with-changed-default', variant: 'changed', allow: false, expected: [] },
    { label: 'switch-to-write', variant: 'changed', preset: 'quiet-write', allow: true,
      expected: [select('quiet-write'), sandbox('workspace-write')] },
    { label: 'permission-then-policy-override', variant: 'pinned', preset: 'a-review', policy: 'never',
      allow: true, expected: [select('a-review'), approval('ask'), approval('never')] },
    { label: 'preserve-on-original-readback', variant: 'pinned', allow: true, expected: [], stock: true },
  ]) {
    previous = await run({ ...sample, ...(cli && !sample.stock && { backend: 'rust' }) }, previous);
    cases.push(previous.proof);
  }
  const inferred = await run({ label: 'infer-first-configured-alias', variant: 'inferred', allow: true,
    expected: [select('z-review'), sandbox('workspace-write'), approval('ask')],
    ...(cli && { backend: 'rust' }) });
  cases.push(inferred.proof);
  const backend = cli ? { backend: 'rust' } : {};
  cases.push((await run({ label: 'reselect-effective-name', variant: 'inferred', preset: 'z-review',
    allow: true, expected: [], ...backend }, inferred)).proof);
  cases.push((await run({ label: 'fresh-explicit-after-default', variant: 'pinned', preset: 'quiet-write',
    allow: true, expected: [select('z-locked'), sandbox('read-only'), approval('never'),
      select('quiet-write'), sandbox('workspace-write')], ...backend })).proof);
  cases.push((await run({ label: 'ordered-index-keys-from-yaml-alias', variant: 'numbered',
    allow: true, expected: [select('2'), sandbox('workspace-write'), approval('ask')], ...backend })).proof);
  return cases;
}

async function verifyRecovery({ id, events }) {
  const lastAsk = events.findLastIndex(event => event.type === 'approval/asked');
  assert.ok(lastAsk >= 0);
  const approval = events[lastAsk].data;
  const cut = events.slice(0, lastAsk + 1);
  const root = join(scratch, 'interrupted-approval');
  await withDshHistory(install, root, 'zstd', store => writeHistory(store, id, workspace, cut));
  const script = join(scratch, 'recovery.json');
  await writeFile(script, JSON.stringify([{ text: ['Recovered approval fixture.'] }]));
  const before = await readFile(output, 'utf8');
  const child = spawn(cli, ['headless', '--data-dir', root, '--workspace', workspace, '--session-id', id,
    '--script', script, '--json', '--', 'Resume after an interrupted approval.'],
  { cwd: workspace, env, timeout: 15000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stdout.resume();
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const [code] = await once(child, 'close');
  assert.equal(code, 0, stderr);
  assert.equal(await readFile(output, 'utf8'), before);
  const reopened = await stockHistory(id, root);
  assert.deepEqual(reopened.slice(0, cut.length), cut);
  assert.equal(reopened[cut.length].type, 'approval/decided');
  assert.deepEqual(reopened[cut.length].data, { id: approval.id, outcome: 'cancelled' });
  const settlements = reopened.slice(cut.length);
  const result = settlements.find(event => event.type === 'tool/result'
    && event.data.message.toolCallId === approval.callId);
  assert.equal(result.data.error?.code, 'TOOL_OUTCOME_UNKNOWN');
  assert.equal(settlements.filter(event => event.type === 'approval/decided').length, 1);
  assert.equal(settlements.find(event => event.type === 'turn/end')?.data.reason.kind, 'interrupted');
  return { originalStoreReadsRestart: true, approvalOutcome: 'cancelled',
    olderAuditUnchanged: true, originalFileUnchanged: true, interruptedToolCode: result.data.error.code };
}

async function verifyStanding() {
  const cases = [];
  let previous;
  let interruptedApproval;
  for (const config of [
    { label: 'write-allowed', preset: 'workspace-write', allow: true },
    { label: 'deny-explicit', preset: 'read-only', policy: 'never', allow: false },
    ...(cli ? [
      { label: 'deny-adopted-rust', backend: 'rust', allow: false },
      { label: 'deny-adopted-node', backend: 'dsh', tool: 'edit', allow: false },
      { label: 'deny-never-approval', backend: 'rust', escalation: 'rejected', allow: false },
      { label: 'deny-ask-approval', backend: 'dsh', policy: 'ask', escalation: 'unavailable', allow: false },
      { label: 'write-restored', backend: 'rust', preset: 'workspace-write', allow: true },
      { label: 'write-restored-node', backend: 'dsh', allow: true },
      { label: 'write-official-adopts', allow: true },
    ] : [
      { label: 'deny-resumed', allow: false },
      { label: 'deny-never-approval', escalation: 'rejected', allow: false },
      { label: 'deny-ask-approval', policy: 'ask', escalation: 'unavailable', allow: false },
      { label: 'write-restored', preset: 'workspace-write', allow: true },
    ]),
  ]) {
    previous = await run(config, previous);
    cases.push(previous.proof);
    if (config.escalation === 'unavailable') interruptedApproval = previous;
  }
  for (const source of ['environment', 'profile']) {
    const sample = await run({ label: 'readonly-default-' + source, source, allow: false,
      ...(cli && { backend: 'rust' }) });
    cases.push(sample.proof);
  }
  return { cases, ...(cli && { recovery: await verifyRecovery(interruptedApproval) }) };
}

try {
  const evidence = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    ...(cli && { cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex') }),
    ...(mode === 'preset' ? { cases: await verifyPresets() } : await verifyStanding()) };
  await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence));
} finally {
  server.closeAllConnections();
  server.close();
}
