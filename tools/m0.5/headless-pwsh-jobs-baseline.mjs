import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, report, candidate] = process.argv.slice(2);
assert.ok(installation && report, 'pass the locked DSH installation and an evidence path');
assert.equal(process.platform, 'win32');
const install = resolve(installation);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-headless', 'dsh-tool-pwsh', 'dsh-jobs-local', 'dsh-tool-jobs']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}

const root = await privateShellRoot(join(tmpdir(), 'dshr-pwsh-jobs-'));
const workspace = join(root, 'workspace');
const data = join(root, 'sessions');
const patch = join(root, 'headless.patch.yml');
const profile = join(root, 'dshr.json');
await mkdir(workspace);
if (candidate) await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home: join(root, 'home'), patches: [patch] } }));

const task = 'Run the fixed background-job compatibility fixture.';
const marker = 'dshr_background_marker';
const prefixMarker = 'dshr_before_promotion';
const toolNames = ['pwsh', 'job_list', 'job_output', 'job_kill'];
let active;
function call(name, property, args) {
  return { name, id: `fixture_${active.step}_${name}`, property, args };
}

const server = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    req.setEncoding('utf8');
    let body = '';
    for await (const part of req) body += part;
    const input = JSON.parse(body);
    assert.ok(toolNames.every(name => input.tools.some(tool => tool.name === name)));
    const blocks = input.messages.flatMap(message => message.content);
    const latest = blocks.find(block => block.type === 'tool_result' && block.tool_use_id === active.previous?.id);
    let next;
    if (active.step === 0) {
      const { properties } = input.tools.find(tool => tool.name === 'pwsh').input_schema;
      assert.equal(properties.run_in_background.type, 'boolean');
      assert.equal(properties.timeoutMs.type, 'number');
      const sleepSeconds = ['collect', 'notice'].includes(active.mode) ? 2 : active.mode === 'promote' ? 7 : 25;
      const command = `Start-Sleep -Seconds ${sleepSeconds}; Write-Output '${marker}'`;
      next = call('pwsh', 'command', { description: 'Print a fixed test marker after a bounded sleep',
        ...(active.mode === 'promote' ? { timeoutMs: 4_000, command: `Write-Output '${prefixMarker}'; ${command}` }
          : { run_in_background: true, command }) });
    } else if (active.mode === 'notice' && active.step === 2) {
      const notice = blocks.find(block => block.type === 'text' && block.text.includes(`background job ${active.jobId}`));
      assert.ok(notice?.text.includes(marker), JSON.stringify(notice));
    } else {
      assert.ok(latest && !latest.is_error, JSON.stringify(latest));
      const content = JSON.stringify(latest.content);
      switch (active.previous.name) {
        case 'pwsh': {
          active.jobId = content.match(/(?:started|moved to) background job ([\w-]+)/)?.[1];
          assert.ok(active.jobId, content);
          if (active.mode === 'collect') next = call('job_list', undefined, {});
          if (active.mode === 'kill') next = call('job_kill', 'job_id', { job_id: active.jobId });
          if (active.mode === 'notice') await delay(6_000);
          if (active.mode === 'promote') assert.ok(content.includes(prefixMarker), content);
          if (['promote', 'cancel'].includes(active.mode)) {
            next = call('job_output', 'job_id', { job_id: active.jobId, wait: true, timeout_ms: 12_000 });
          }
          break;
        }
        case 'job_list':
          assert.ok(content.includes(active.jobId), content);
          next = call('job_output', 'job_id', { job_id: active.jobId, wait: true, timeout_ms: 12_000 });
          break;
        case 'job_output':
          if (active.mode === 'kill') {
            assert.match(content, /killed/);
            assert.ok(!content.includes(marker), content);
          } else if (!active.collected) {
            assert.ok(content.includes(marker), content);
            assert.ok(!content.includes(prefixMarker), 'job_output must continue after output collected by pwsh');
            active.collected = true;
            if (active.mode === 'collect') next = call('job_output', 'job_id', { job_id: active.jobId });
          } else {
            assert.ok(!content.includes(marker), 'the second read must not replay consumed output');
          }
          break;
        case 'job_kill':
          assert.ok(content.includes(active.jobId), content);
          next = call('job_output', 'job_id', { job_id: active.jobId, wait: true, timeout_ms: 12_000 });
          break;
      }
    }
    active.previous = next;
    active.step++;
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const answer = messagesAnswer(filtered, next ? [next] : 'text', workspace, false, task);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    active.failure = error;
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

const endpoint = 'http://127.0.0.1:' + server.address().port;
const loopbackGuard = new URL('./loopback-only.mjs', import.meta.url).href;
await writeFile(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true },
  { id: 'agent-instructions', disabled: true },
  { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
  { id: 'llm-deepseek', config: { reasoningEffort: 'off', baseURL: endpoint, apiKeyEnv: 'DSHR_FIXTURE_MODEL_KEY' } },
]));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
Object.assign(env, {
  DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
  DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: endpoint,
  DSHR_FIXTURE_MODEL_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(server.address().port),
});
const cli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const expectations = {
  collect: { requests: 5, status: 'completed', cause: 'producer' },
  kill: { requests: 4, status: 'killed', cause: 'kill' },
  exit: { requests: 2, status: 'killed', cause: 'teardown' },
  notice: { requests: 3, status: 'completed', cause: 'producer' },
  promote: { requests: 3, status: 'completed', cause: 'producer' },
  cancel: { requests: 2, status: 'killed', cause: 'teardown' },
};
const modes = ['collect', 'kill', 'exit', 'notice', 'promote'];
async function verify(program, entry, scenarios = modes) {
  const cases = [];
  for (const mode of scenarios) {
    active = { mode, step: 0 };
    let stdout;
    let exitCode = 0;
    try {
      ({ stdout } = await exec(program, [...entry,
        ...(mode === 'cancel' ? ['--cancel-after-ms', '4500'] : []),
        '--permission-mode', 'read-only', '--approval-policy', 'never', '--json', '--', task],
      { cwd: workspace, env, timeout: 45_000, maxBuffer: 4 * 1024 * 1024 }));
    } catch (error) {
      if (active.failure) throw new Error(`${mode} request ${active.step} failed: ${error.stderr ?? ''}`, { cause: active.failure });
      if (mode !== 'cancel' || error.code !== 1) throw error;
      stdout = error.stdout;
      exitCode = error.code;
    }
    const stream = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    const final = stream.at(-1);
    assert.equal(final.type, 'final');
    assert.equal(exitCode, mode === 'cancel' ? 1 : 0);
    assert.equal(final.reason.kind, mode === 'cancel' ? 'aborted' : 'completed');
    const expected = expectations[mode];
    assert.equal(active.step, expected.requests);
    const events = await withDshHistory(install, data, 'zstd', async store => {
      const handle = await store.open(final.sessionId, 'read');
      try { return (await handle.read()).events; } finally { await handle.close(); }
    });
    const callEvents = events.filter(event => event.type === 'tool/call');
    const lifecycle = events.filter(event => event.type === 'job/registered' || event.type === 'job/settled');
    const notices = events.filter(event => event.type === 'user/message' && event.data?.source?.kind === 'tool-jobs');
    const lastTurnEnd = events.findLast(event => event.type === 'turn/end').seq;
    assert.deepEqual(lifecycle.map(event => event.type), ['job/registered', 'job/settled']);
    assert.ok(lifecycle.every(event => event.data.jobId === active.jobId));
    assert.equal(lifecycle[0].seq, callEvents[0].seq + 1);
    assert.equal(lifecycle[0].data.owner, final.sessionId);
    assert.deepEqual(lifecycle[0].data.toolCall, { callId: 'fixture_0_pwsh', rootCallId: 'fixture_0_pwsh' });
    assert.equal(notices.length, mode === 'notice' ? 1 : 0);
    assert.equal(lifecycle[1].data.status, expected.status);
    assert.equal(lifecycle[1].data.cause, expected.cause);
    assert.equal(lifecycle[1].seq > lastTurnEnd, expected.cause === 'teardown');
    if (mode === 'cancel') {
      assert.equal(events.findLast(event => event.type === 'tool/call').data.name, 'job_output');
      assert.equal(events.findLast(event => event.type === 'tool/result').data.error.code, 'TOOL_OUTCOME_UNKNOWN');
    }
    if (mode === 'notice') {
      assert.equal(notices[0].data.source.form, 'notice');
      assert.ok(notices[0].seq > lifecycle[1].seq && notices[0].seq < lastTurnEnd);
    }
    const normalize = ({ type, seq, data }) => ({ type, seq, data: { ...data, owner: 'session', jobId: 'job' } });
    cases.push({ mode, requests: active.step, exitCode, outputCollectedOnce: active.collected ?? false,
      calls: callEvents.map(event => ({ name: event.data.name, seq: event.seq })),
      lifecycle: lifecycle.map(normalize), completionNoticeCount: notices.length,
      ...(notices.length && { notice: { seq: notices[0].seq, source: notices[0].data.source, inlineOutputVerified: true } }),
      lastTurnEnd,
      streamLifecycle: stream.filter(event => /^job\//.test(event.type)).map(event => event.type) });
  }
  return cases;
}

async function verifyGrants(program) {
  const script = join(root, 'grants.json');
  await writeFile(script, JSON.stringify([
    { calls: [
      { name: 'job_list', arguments: {} },
      { name: 'pwsh', arguments: { description: 'Print a fixed withheld test marker', command: `Write-Output '${marker}'`,
        run_in_background: true } },
      { name: 'job_kill', arguments: { job_id: 'pwsh-0000000000000000' } },
    ] },
    { text: ['Checked individual job tool grants.'] },
  ]));
  const { stdout } = await exec(program, ['headless', '--profile', profile, '--script', script,
    '--permission-mode', 'read-only', '--approval-policy', 'never', '--allow-tool', 'job_list', '--json', '--', task],
  { cwd: workspace, env, timeout: 15_000 });
  const stream = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(stream.at(-1).sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const results = events.filter(event => event.type === 'tool/result');
  assert.equal(results.length, 3);
  assert.equal(results[0].data.message.content[0].text, '(no background jobs)');
  assert.deepEqual(results.slice(1).map(event => event.data.error.code), ['TOOL_NOT_FOUND', 'TOOL_NOT_FOUND']);
  assert.ok(!events.some(event => event.type.startsWith('job/')));
  return { allowed: 'job_list', emptyList: true, pwshDenied: true, jobKillDenied: true };
}
let cases, compatibility;
try {
  cases = await verify(process.execPath, ['--import', loopbackGuard, cli, '--profile', 'headless', '--patch', patch]);
  if (candidate) {
    const program = resolve(candidate);
    const entry = ['headless', '--profile', profile, '--model', 'deepseek-flash',
      ...toolNames.flatMap(name => ['--allow-tool', name])];
    const rust = await verify(program, entry);
    const original = await verify(program, [...entry, '--shell-job-backend', 'dsh']);
    const semantics = rows => rows.map(row => ({ mode: row.mode, outputCollectedOnce: row.outputCollectedOnce,
      calls: row.calls.map(call => call.name), completionNoticeCount: row.completionNoticeCount,
      terminalStatus: row.lifecycle[1].data.status, terminalCause: row.lifecycle[1].data.cause,
      settledAfterTurn: row.lifecycle[1].seq > row.lastTurnEnd, streamLifecycle: row.streamLifecycle }));
    assert.deepEqual(semantics(rust), semantics(cases));
    assert.deepEqual(semantics(original), semantics(cases));
    const cancellation = { rust: (await verify(program, entry, ['cancel']))[0],
      original: (await verify(program, [...entry, '--shell-job-backend', 'dsh'], ['cancel']))[0] };
    compatibility = { cliSha256: createHash('sha256').update(await readFile(program)).digest('hex'),
      exactToolsAndTerminalBehavior: true, rust, original, cancellation, explicitGrants: await verifyGrants(program) };
  }
} finally {
  server.close();
}
await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
  permission: 'read-only', officialLogReadback: true, cases, ...(compatibility && { compatibility }) }, null, 2) + '\n');
