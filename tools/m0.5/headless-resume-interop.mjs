import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { appendFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, beforeArg, candidateArg, report] = process.argv.slice(2);
assert.ok(installArg && beforeArg && candidateArg, 'pass the locked DSH install, old DSHR, and candidate DSHR');
const [install, before, cli] = [installArg, beforeArg, candidateArg].map(path => resolve(path));
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const root = mkdtempSync(join(parent, 'dshr-headless-resume-'));
const cwd = join(root, 'workspace');
mkdirSync(cwd);
const id = 'preview-resume';
const seedPrompt = 'Remember the workspace checklist.';
const seedReply = 'I recorded the checklist.';
const todo = { content: 'Check original readback', status: 'pending' };

function fixture(name, data) {
  const path = join(root, name);
  writeFileSync(path, JSON.stringify(data));
  return path;
}
const model = fixture('seed.json', [
  { calls: [{ name: 'todo_write', arguments: { todos: [todo] } }] },
  { text: [seedReply] },
]);
const storagePatch = fixture('jsonl.yml', [
  { id: 'session-persistence-jsonl', config: { compression: 'none' } },
]);
const dshEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const digest = bytes => createHash('sha256').update(bytes).digest('hex');

function run(exe, args, exit = 0) {
  const child = spawnSync(exe, args, { cwd, encoding: 'utf8', timeout: 30000, maxBuffer: 16 * 1024 * 1024 });
  assert.ifError(child.error);
  assert.equal(child.status, exit, child.stderr);
  return child;
}
const location = data => ['--data-dir', data, '--session', id];
function history(data, original = false) {
  const flags = original ? ['--persistence', 'dsh', '--dsh-install', install] : [];
  return JSON.parse(run(cli, ['history', ...location(data), ...flags]).stdout);
}
function stat(data) {
  return JSON.parse(run(cli, ['stat', ...location(data)]).stdout);
}
function exportSession(data, destination, code = 0) {
  return run(cli, ['export-headless', ...location(data), '--output-data-dir', destination], code);
}

const serverErrors = [];
const requests = [];
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const chunk of request) raw += chunk;
    const input = JSON.parse(raw);
    const text = input.messages.flatMap(message => message.content).filter(block => block.type === 'text').map(block => block.text);
    assert.ok(text.includes(seedPrompt));
    assert.ok(text.includes(seedReply));
    const updates = input.messages.filter(message => message.role === 'system');
    assert.ok(updates.length > 0);
    for (const [index, message] of input.messages.entries()) {
      if (message.role === 'system') {
        assert.ok(['user', 'system'].includes(input.messages[index - 1]?.role));
      }
    }
    const answer = messagesAnswer(input, 'text');
    requests.push(updates);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    serverErrors.push(String(error));
    response.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

async function modelTurn(exe, args, name) {
  const uri = 'http://127.0.0.1:' + server.address().port;
  const task = spawn(exe, args, { cwd, timeout: 55000, stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...dshEnv, DSH_HOME: join(root, 'dsh-home'), DSH_TELEMETRY_MODE: 'DISABLED',
      DEEPSEEK_BASE_URL: uri, DEEPSEEK_API_KEY: fixtureKey } });
  let stdout = '';
  let stderr = '';
  task.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  task.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const count = requests.length;
  const started = performance.now();
  const [code, signal] = await once(task, 'close');
  assert.equal(code, 0, `${name}: ${signal}\n${stderr}\n${serverErrors.join('\n')}`);
  assert.equal(requests.length - count, 1);
  assert.equal(stdout.trim(), 'Fixture acknowledged.');
  return performance.now() - started;
}

function originalTurn(data, name) {
  const patch = fixture(name + '-official.yml', [
    { id: 'session-title-llm', disabled: true },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: name === 'jsonl' ? 'none' : 'zstd' } },
  ]);
  return modelTurn(process.execPath, [resolve(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js'), '--profile', 'headless',
    '--patch', patch, '--session-id', id, prompt], name);
}

const cases = [];
try {
  for (const name of ['jsonl', 'zstd', 'fresh']) {
    const source = join(root, name + '-source');
    const old = name !== 'fresh';
    const profile = fixture(name + '.json', { dataDir: source, dshInstall: install,
      ...(name === 'jsonl' && { dshProfile: { name: 'headless', home: join(root, 'dsh-home'), patches: [storagePatch] } }) });
    run(old ? before : cli, ['run', '--profile', profile, '--session', id, '--script', model,
      '--allow-tool', 'todo_write', '--', seedPrompt]);
    if (old) run(before, ['title', ...location(source), '--dsh-install', install, '--refresh']);
    const original = history(source);
    const originalFile = stat(source).location.path;
    const sourceHash = digest(readFileSync(originalFile));
    assert.equal(original.events.find(event => event.surfaceOp)?.type, old ? 'user/message' : 'system/message');
    const destination = join(root, name + '-copy');
    const exportStarted = performance.now();
    const metadata = JSON.parse(exportSession(source, destination).stdout);
    const exportMs = performance.now() - exportStarted;
    assert.equal(metadata.systemHeadAdded, old);
    assert.equal(metadata.sessionId, id);
    assert.equal(metadata.cwd, cwd);
    assert.equal(existsSync(metadata.path), true);
    assert.ok(metadata.path.endsWith(name === 'jsonl' ? '.jsonl' : '.jsonl.zstd'));
    assert.match(exportSession(source, destination, 1).stderr, /183|already exists/i);
    const childDestination = join(source, 'nested-copy');
    assert.match(exportSession(source, childDestination, 1).stderr, /outside the source data root/);
    assert.equal(existsSync(childDestination), false);
    const exported = history(destination, true);
    assert.deepEqual(history(destination), exported);
    assert.deepEqual(exported.header, original.header);
    const head = exported.events.find(event => event.surfaceOp);
    assert.equal(head.type, 'system/message');
    assert.deepEqual(head.data.message.content, []);
    if (old) {
      assert.equal(exported.events.length, original.events.length + 1);
      const rebase = seq => seq < head.seq ? seq : seq + 1;
      for (const row of original.events) {
        const expected = structuredClone(row);
        expected.seq = rebase(row.seq);
        if (row.sourceEventSeqs) expected.sourceEventSeqs = row.sourceEventSeqs.map(rebase);
        if (row.type === 'session/title') expected.data.messageSeqs = row.data.messageSeqs.map(rebase);
        assert.deepEqual(exported.events[expected.seq], expected);
      }
      assert.ok(original.events.some(event => event.type === 'session/title' && event.data.messageSeqs.length));
    } else {
      assert.deepEqual(exported, original);
    }
    assert.equal(digest(readFileSync(originalFile)), sourceHash);

    // A freshly created session can be handed directly to Headless.
    const adopted = old ? destination : source;
    const headlessMs = await originalTurn(adopted, name);
    const resumed = history(adopted, true);
    assert.deepEqual(history(adopted), resumed);
    assert.deepEqual(resumed.events.slice(0, exported.events.length), exported.events);
    const suffix = resumed.events.slice(exported.events.length);
    const update = suffix.find(event => event.type === 'system/message');
    assert.equal(update.surfaceOp, 'append');
    const expectedUpdates = [{ role: 'system', content: update.data.message.content }];
    assert.deepEqual(requests.at(-1), expectedUpdates);
    assert.equal(suffix.find(event => event.type === 'turn/end').data.reason.kind, 'completed');
    const rustMs = await modelTurn(cli, ['run', ...location(adopted), '--model', 'deepseek-flash', '--', 'Verify Rust can continue.'], 'Rust');
    assert.deepEqual(requests.at(-1), expectedUpdates);
    const again = history(adopted, true);
    assert.deepEqual(history(adopted), again);
    assert.deepEqual(again.events.slice(0, resumed.events.length), resumed.events);
    if (old) assert.equal(digest(readFileSync(originalFile)), sourceHash);
    cases.push({ name, insertedSystemHead: old, originalEvents: original.events.length,
      suffixEvents: suffix.length, exportMs, headlessMs, rustMs, originalAndRustReadback: true,
      originalAppendedValidSystemUpdate: true, rustReplayedTheSameSystemUpdate: true, ...(old && { sourceUnchanged: true }) });
  }

  const source = join(root, 'jsonl-source');
  const partial = join(root, 'partial-source');
  cpSync(source, partial, { recursive: true });
  const partialFile = stat(partial).location.path;
  appendFileSync(partialFile, '{"type":');
  const partialTarget = join(root, 'partial-target');
  assert.match(exportSession(partial, partialTarget, 1).stderr, /requires a complete source log/);
  assert.equal(existsSync(partialTarget), false);

  const extension = join(root, 'extension-source');
  cpSync(source, extension, { recursive: true });
  await withDshHistory(install, extension, 'none', async store => {
    const handle = await store.open(id, 'write');
    try { await handle.append([{ seq: history(extension).events.length, type: 'plugin:unknown', ignorable: true,
      time: Date.now(), data: { reference: 2 } }]); } finally { await handle.close(); }
  });
  const extensionTarget = join(root, 'extension-target');
  assert.match(exportSession(extension, extensionTarget, 1).stderr, /cannot add a Headless system message/);
  assert.equal(existsSync(extensionTarget), false);
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
const output = JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, platform: process.platform,
  cliSha256: digest(readFileSync(cli)), oldCliSha256: digest(readFileSync(before)), cases,
  rejectsOverwriteAndNestedDestination: true, partialAndUnknownCoordinateRejectedBeforeExport: true,
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
else process.stdout.write(output);
