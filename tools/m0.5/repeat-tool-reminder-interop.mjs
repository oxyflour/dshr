import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg && report);
const install = resolve(installArg);
const cli = resolve(cliArg);
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
for (const name of ['dsh', 'dsh-repeat-tool-reminder']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const official = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const parent = await mkdtemp(join(tmpdir(), 'dshr-repeat-tools-'));
const workspace = join(parent, 'workspace');
await mkdir(workspace);
await writeFile(join(workspace, 'sample.txt'), 'First line.\nSecond line.\n');

const task = 'Run the repeated read fixture.';
const read = (id, args = { file_path: 'sample.txt', limit: 1, offset: 1 }) => ({ name: 'read', id, args });
const readReordered = (id) => read(id, { offset: 1, limit: 1, file_path: 'sample.txt' });
const missing = (id) => read(id, { file_path: 'missing.txt' });
const glob = { name: 'glob', id: 'ignored_glob', args: { pattern: '*.txt' } };
const chain = [
  [read('first')],
  [glob],
  [readReordered('second')],
  [read('third'), readReordered('fourth')],
  [missing('missing_first')],
  [missing('missing_second')],
];
const defaultChain = Array.from({ length: 8 }, (_, i) => [read('default_' + i)]);
const disabledChain = [[read('disabled_first')], [readReordered('disabled_second')], [read('disabled_third')]];
const resumeChain = [[missing('resume_first')], [missing('resume_second')]];
const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
let active;

const server = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    req.setEncoding('utf8');
    let raw = '';
    for await (const chunk of req) raw += chunk;
    const input = JSON.parse(raw);
    const blocks = input.messages.flatMap(message => message.content);
    const index = active.requests++;
    const results = blocks.filter(block => block.type === 'tool_result' && active.ids.has(block.tool_use_id));
    assert.deepEqual(results.map(block => block.tool_use_id), active.batches.slice(0, index).flat().map(call => call.id));
    const visible = blocks.filter(block => block.type === 'text' &&
      (block.text.startsWith('Repeated tool call detected:') || block.text.startsWith('You are repeating the exact same tool call')));
    active.wireReminders.push(visible.map(block => block.text));
    if (active.stopAfterReminder && visible.length) active.stoppedOnReminder = true;
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const batch = active.stoppedOnReminder ? null : active.batches[index];
    const response = messagesAnswer(filtered, batch ?? 'text', workspace, false, task);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(response);
  } catch (error) {
    active.failure = error;
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const endpoint = 'http://127.0.0.1:' + server.address().port;

async function run(engine, mode, batches, { resume, stopAfterReminder = false } = {}) {
  const root = join(parent, engine + '-' + (resume ? 'custom' : mode));
  const data = join(root, 'sessions');
  const home = join(root, 'home');
  const patch = join(root, 'patch.yml');
  const profile = join(root, 'dshr.json');
  const native = engine === 'rust';
  if (!resume) {
    await mkdir(root);
    const plugin = { id: 'repeat-tool-reminder' };
    if (mode === 'disabled' || mode === 'loop-disabled') plugin.disabled = true;
    if (mode === 'invalid') plugin.config = { thresholds: [2, 2] };
    if (mode === 'custom' || mode === 'mixed') plugin.config = {
      thresholds: [4, 2], include: ['read', 'gl*'], exclude: ['glo*'], argumentsPreviewChars: 21,
    };
    await writeFile(patch, JSON.stringify([
      { id: 'session-title-llm', disabled: true },
      { id: 'agent-instructions', disabled: true },
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
      { id: 'llm-deepseek', config: { reasoningEffort: 'off' } },
      plugin,
    ]));
    await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
      dshProfile: { name: 'headless', home, patches: [patch] } }));
  }
  const args = native
    ? ['headless', '--profile', profile, '--model', 'deepseek-flash', '--allow-tool', 'read', '--allow-tool', 'glob']
    : [official, '--profile', 'headless', '--patch', patch];
  if (mode === 'mixed') args.push('--read-backend', 'dsh');
  if (resume) args.push('--session-id', resume.id);
  active = { batches, ids: new Set(batches.flat().map(call => call.id)), requests: 0, wireReminders: [], stopAfterReminder };
  const started = performance.now();
  let output;
  try {
    output = await exec(native ? cli : process.execPath, [...args, '--json', '--', task],
      { cwd: workspace, timeout: 40_000, maxBuffer: 4 * 1024 * 1024, env: {
        ...environment, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
        DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: endpoint,
      } });
  } catch (error) {
    if (active.failure) throw active.failure;
    if (mode !== 'invalid') throw error;
    assert.equal(active.requests, 0);
    assert.match(error.stderr + error.stdout, /repeat-tool-reminder.*thresholds/is);
    return { invalidConfigRejectedBeforeProviderCall: true };
  }
  if (active.failure) throw active.failure;
  const elapsedMs = performance.now() - started;
  const final = output.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
  assert.equal(final.type, 'final', JSON.stringify(final));
  assert.equal(final.reason.kind, 'completed');
  const all = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(final.sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const events = all.slice(resume?.size ?? 0);
  const reminders = events.filter(({ type, data }) => type === 'user/message' && data.source.kind === 'repeat-tool-reminder');
  const results = events.filter(({ type }) => type === 'tool/result');
  assert.deepEqual(results.map(({ data: event }) => event.message.toolCallId), batches.slice(0, active.requests - 1).flat().map(call => call.id));
  for (const result of results) {
    assert.equal(result.data.message.isError, result.data.message.toolCallId.includes('missing') ||
      result.data.message.toolCallId.startsWith('resume'));
  }
  const splices = events.filter(({ type, data }) => type === 'agent/inbox/spliced' && data.target === 'next-step');
  const pending = splices.flatMap(event => event.data.inserted).filter(message => message.source.kind === 'repeat-tool-reminder');
  assert.deepEqual(pending, reminders.map(event => event.data));
  for (const reminder of reminders) {
    const lastResult = events.slice(0, events.indexOf(reminder)).findLast(event => event.type === 'tool/result');
    assert.ok(lastResult && lastResult.seq < reminder.seq);
  }
  const normalized = reminders.map(event => ({ source: event.data.source, content: event.data.content }));
  if (!resume) assert.deepEqual(active.wireReminders.at(-1), normalized.map(event => event.content[0].text));
  return { id: final.sessionId, size: all.length, elapsedMs, requests: active.requests, calls: results.length,
    reminders: normalized, wireReminders: active.wireReminders, originalLogReadback: true,
    workers: output.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length };
}

try {
  const cases = [];
  for (const [mode, batches, summaries] of [
    ['custom', chain, ['read × 2', 'read × 4', 'read × 2']],
    ['default', defaultChain, ['read × 3', 'read × 5', 'read × 8']],
    ['disabled', disabledChain, []],
  ]) {
    const original = await run('original', mode, batches);
    const rust = await run('rust', mode, batches);
    assert.deepEqual(rust.reminders.map(row => row.source.summary), summaries);
    assert.deepEqual(rust.reminders, original.reminders);
    assert.deepEqual(rust.wireReminders, original.wireReminders);
    assert.equal(rust.workers, 0);
    if (mode === 'custom') {
      assert.match(rust.reminders[1].content[0].text, /- arguments: .*… \(\+\d+ more chars\)/);
      const resumedOriginal = await run('original', mode, resumeChain, { resume: original });
      const resumedRust = await run('rust', mode, resumeChain, { resume: rust });
      assert.deepEqual(resumedRust.reminders.map(row => row.source.summary), ['read × 2']);
      assert.deepEqual(resumedRust.reminders, resumedOriginal.reminders);
      cases.push({ mode: 'resumed', original: resumedOriginal, rust: resumedRust });
      const mixed = await run('rust', 'mixed', batches);
      assert.deepEqual(mixed.reminders, original.reminders);
      assert.deepEqual(mixed.wireReminders, original.wireReminders);
      assert.equal(mixed.workers, 1);
      cases.push({ mode: 'mixed', rust: mixed });
    }
    cases.push({ mode, original, rust });
  }
  const loopEnabled = await run('rust', 'loop-enabled', defaultChain, { stopAfterReminder: true });
  const loopDisabled = await run('rust', 'loop-disabled', defaultChain, { stopAfterReminder: true });
  assert.deepEqual([loopEnabled.calls, loopEnabled.requests, loopDisabled.calls, loopDisabled.requests], [3, 4, 8, 9]);
  const invalidConfig = await run('rust', 'invalid', []);
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    cases, fixtureModelStopsOnlyWhenReminded: { enabled: loopEnabled, disabled: loopDisabled }, invalidConfig }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
