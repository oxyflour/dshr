import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, candidateArg, controlArg, report, count = '1'] = process.argv.slice(2);
assert.ok(installArg && candidateArg && controlArg);
const [installation, candidate, control] = [installArg, candidateArg, controlArg].map(path => resolve(path));
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 1);
const require = createRequire(join(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
assert.equal(require('@deepseek-ai/dsh-agent-instructions/package.json').version, version);
const scratch = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(scratch, { recursive: true });
const root = mkdtempSync(join(scratch, 'dshr-instructions-'));
const repo = join(root, 'repo');
const cwd = join(repo, 'work');
const dshHome = join(root, 'dsh-home');
const agentsHome = join(root, 'agents-home');
const empty = join(root, 'empty');
const emptyHome = join(root, 'empty-home');
const outside = join(root, 'outside');
const nodeCli = join(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const write = (name, data) => {
  mkdirSync(resolve(name, '..'), { recursive: true });
  writeFileSync(name, data);
};
const token = {
  global: 'Fixture global rule A.', root: 'Fixture project rule A.', local: 'Fixture local rule A.',
  folder: 'Fixture work rule A.', nested: 'Fixture nested rule A.', excluded: 'Fixture outside rule.',
};
const rootFile = join(repo, 'AGENTS.md');
const local = join(repo, 'AGENTS.local.md');
const fixture = join(root, 'script.json');
write(join(repo, '.git'), 'fixture marker');
write(join(dshHome, 'AGENTS.md'), token.global);
write(join(agentsHome, 'AGENTS.md'), '  ' + token.global + '\n');
write(rootFile, token.root);
write(join(repo, 'CLAUDE.md'), token.root + '\n');
write(local, token.local);
write(join(cwd, 'AGENTS.md'), token.folder);
write(join(cwd, 'nested', 'AGENTS.md'), token.nested);
write(join(cwd, 'nested', 'file.txt'), 'Touch this fixture only.\n');
write(join(outside, 'AGENTS.md'), token.excluded);
write(fixture, JSON.stringify([{ text: chunks }]));
for (const path of [empty, emptyHome]) mkdirSync(path);
const linked = join(cwd, 'linked');
symlinkSync(outside, linked, 'junction');

let receiver;
let requestErrors = [];
const frame = record => 'event: ' + record.type + '\ndata: ' + JSON.stringify(record) + '\n\n';
const readCall = 'tool_instructions_nested';
const toolResponse = ({ id, name, args }) => [
  { type: 'message_start', message: { id: 'msg_read', role: 'assistant', usage: { input_tokens: 20, output_tokens: 0 } } },
  { type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id, name, input: {} } },
  { type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: JSON.stringify(args) } },
  { type: 'content_block_stop', index: 0 },
  { type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 6 } },
  { type: 'message_stop' },
].map(frame).join('');
const server = createServer(async (req, response) => {
  const arrived = performance.now();
  try {
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    let raw = '';
    req.setEncoding('utf8');
    for await (const part of req) raw += part;
    const body = JSON.parse(raw);
    receiver.requests.push({ arrived, body });
    if (receiver.hold) return;
    const tool = receiver.requests.length === 1 && receiver.tool;
    if (tool) assert.ok(body.tools.some(item => item.name === tool.name));
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(tool ? toolResponse(tool) : messagesAnswer(body));
  } catch (error) {
    requestErrors.push(String(error));
    if (!response.headersSent) response.writeHead(400);
    response.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const baseEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(baseEnv, { DEEPSEEK_API_KEY: fixtureKey,
  DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port,
  DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });
const envFor = (home, agents) => ({ ...baseEnv, DSH_HOME: home, DSH_AGENTS_HOME: agents });
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const id = 'instructions';
const options = data => ['--data-dir', data, '--session', id];
const inspect = (args, env = envFor(dshHome, agentsHome)) => {
  const result = spawnSync(candidate, args, { cwd, env, encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
};
function events(data) {
  const sessions = inspect(['list', '--data-dir', data]);
  assert.equal(sessions.length, 1);
  return inspect(['history', '--data-dir', data, '--session', sessions[0].header.id]).events;
}
const instructions = history => history.filter(event => event.type === 'user/message' && event.data.source.kind === 'agent-instructions');
const comparable = event => ({ content: event.data.content, source: event.data.source });
const textBlocks = body => body.messages.flatMap(message => message.content)
  .filter(block => block.type === 'text').map(block => block.text);

async function execute(kind, label, settings = {}) {
  const { work = cwd, home = dshHome, agents = agentsHome, data = join(root, label),
    disabled = false, resume = false, tool, flags = [], expectedStatus = 0,
    scripted = false, noPath = false, hold = false, standalone = false, instructionConfig = {} } = settings;
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  write(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'agent-instructions', disabled, config: { maxBytes: 65536, ...instructionConfig } },
  ]));
  write(profile, JSON.stringify({ dataDir: data, dshInstall: installation,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const native = kind !== 'headless';
  const program = native ? (kind === 'control' ? control : candidate) : process.execPath;
  const args = native
    ? ['run', ...(standalone ? ['--data-dir', data, '--workspace-instructions'] : ['--profile', profile]),
      '--session', id, '--workspace', work,
      ...(scripted ? ['--script', typeof scripted === 'string' ? scripted : fixture] : []),
      ...(tool ? ['--allow-tool', tool.name] : []), ...flags, '--', prompt]
    : [nodeCli, '--profile', 'headless', '--patch', patch, ...(resume ? ['--session-id', id] : []), prompt];
  const env = envFor(home, agents);
  if (noPath) {
    for (const key of Object.keys(env)) if (key.toLowerCase() === 'path') delete env[key];
    env.Path = '';
  }
  receiver = { requests: [], tool, hold };
  requestErrors = [];
  let stdout = '', stderr = '';
  const start = performance.now();
  const child = spawn(meter || program, meter ? [program, ...args] : args, { cwd: work, env, timeout: 55000, stdio: ['ignore', 'pipe', 'pipe'] });
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [status, signal] = await once(child, 'close');
  const elapsedMs = performance.now() - start;
  assert.equal(status, expectedStatus, label + ' in ' + root + ' ' + signal + '\n' + stderr);
  if (expectedStatus === 0) assert.equal(stdout.trim(), chunks.join(''), stderr);
  assert.deepEqual(requestErrors, []);
  if (!hold) assert.equal(receiver.requests.length, scripted || expectedStatus !== 0 ? 0 : tool ? 2 : 1);
  else assert.equal(receiver.requests.length, 1);
  const tagged = tag => stderr.split(/\r?\n/).filter(line => line.startsWith(tag))
    .map(line => JSON.parse(line.slice(tag.length)));
  const [tree] = tagged('DSHR_PROCESS_TREE ');
  return {
    data, requests: receiver.requests.map(request => request.body),
    sample: { elapsedMs, firstRequestMs: receiver.requests[0]?.arrived - start,
      ...(native ? { workers: tagged('DSHR_NODE_IPC ').length } : {}), tree },
  };
}

let baseline;
let emptyRuns;
const samples = { instructions: [], backend: [], empty: [] };
const warmups = trials > 1 ? 2 : 0;
try {
  baseline = await execute('rust', 'initial');
  assert.equal(baseline.sample.workers, 0);
  const initial = instructions(events(baseline.data));
  assert.equal(initial.length, 1);
  const rendered = initial[0].data.content[0].text;
  assert.deepEqual(initial[0].data.source.changes.map(change => change.path.replaceAll('\\', '/')), [
    '$DSH_HOME/AGENTS.md', 'AGENTS.md', 'AGENTS.local.md', 'work/AGENTS.md',
  ]);
  assert.ok(textBlocks(baseline.requests[0]).includes(rendered));
  const original = await execute('headless', 'initial-headless');
  assert.deepEqual(instructions(events(original.data)).map(comparable), initial.map(comparable));
  const oracle = await execute('rust', 'initial-dsh', { flags: ['--instructions-backend', 'dsh'] });
  assert.equal(oracle.sample.workers, 1);
  assert.deepEqual(oracle.requests, baseline.requests);
  assert.deepEqual(instructions(events(oracle.data)).map(comparable), initial.map(comparable));
  const forceNative = await execute('rust', 'with-instructions-and-no-node', {
    flags: ['--instructions-backend', 'rust'], scripted: true, noPath: true, standalone: true,
  });
  assert.equal(forceNative.sample.workers, 0);
  assert.deepEqual(instructions(events(forceNative.data)).map(comparable), initial.map(comparable));

  const unchanged = await execute('rust', 'unchanged', { data: baseline.data });
  assert.equal(instructions(events(unchanged.data)).length, 1);
  const unchangedOracle = await execute('rust', 'unchanged-dsh', { data: oracle.data, flags: ['--instructions-backend', 'dsh'] });
  assert.deepEqual(unchangedOracle.requests, unchanged.requests);
  write(rootFile, 'Fixture project rule B.');
  unlinkSync(local);
  const changed = await execute('rust', 'changed', { data: baseline.data });
  const revisions = instructions(events(changed.data));
  assert.equal(revisions.length, 2);
  assert.ok(revisions[1].data.source.changes.some(change => change.action === 'replace' && change.path === 'AGENTS.md'));
  assert.ok(revisions[1].data.source.changes.some(change => change.action === 'remove' && change.path === 'AGENTS.local.md'));
  assert.ok(textBlocks(changed.requests[0]).some(text => text.includes('Fixture project rule B.')));
  const changedOracle = await execute('rust', 'changed-dsh', { data: oracle.data, flags: ['--instructions-backend', 'dsh'] });
  assert.equal(changed.sample.workers, 0);
  assert.deepEqual(instructions(events(changedOracle.data)).map(comparable), revisions.map(comparable));
  assert.deepEqual(changedOracle.requests, changed.requests);

  const nested = await execute('rust', 'nested', { data: baseline.data,
    tool: { id: readCall, name: 'read', args: { file_path: 'nested/file.txt' } },
  });
  assert.ok(!textBlocks(nested.requests[0]).some(text => text.includes(token.nested)));
  assert.ok(textBlocks(nested.requests[1]).some(text => text.includes(token.nested)));
  const nestedEvents = events(nested.data);
  assert.equal(nested.sample.workers, 0);
  assert.equal(instructions(nestedEvents).length, 3);
  assert.ok(nestedEvents.find(event => event.type === 'tool/result' && event.data.message.toolCallId === readCall).seq
    < instructions(nestedEvents)[2].seq);
  const copy = join(root, 'exported');
  inspect(['export-headless', ...options(nested.data), '--output-data-dir', copy]);
  await execute('headless', 'original-resume', { data: copy, resume: true });
  await execute('rust', 'rust-resume', { data: copy });
  assert.equal(instructions(events(copy)).length, 3);

  const directory = await execute('rust', 'working-directory', {
    tool: { id: 'tool_change_directory', name: 'working_directory', args: { cd: 'nested' } },
  });
  assert.ok(!textBlocks(directory.requests[0]).some(text => text.includes(token.nested)));
  assert.ok(textBlocks(directory.requests[1]).some(text => text.includes(token.nested)));
  const afterDirectory = instructions(events(directory.data));
  assert.equal(afterDirectory.length, 2);
  assert.notEqual(afterDirectory[0].data.source.baselineIdentity, afterDirectory[1].data.source.baselineIdentity);

  const mutation = join(root, 'mutation-workspace');
  write(join(mutation, 'AGENTS.md'), 'Fixture instruction before authorized write.');
  const written = await execute('rust', 'write-instruction', { work: mutation, tool: {
    id: 'tool_write_instruction', name: 'write',
    args: { file_path: 'AGENTS.md', content: 'Fixture instruction after authorized write.' },
  } });
  assert.ok(!textBlocks(written.requests[0]).some(text => text.includes('after authorized write')));
  assert.equal(written.sample.workers, 0);
  assert.ok(textBlocks(written.requests[1]).some(text => text.includes('after authorized write')));
  assert.ok(instructions(events(written.data))[1].data.source.changes
    .some(change => change.action === 'replace' && change.path === 'AGENTS.md'));

  const denied = await execute('rust', 'link-scope', { work: linked });
  assert.ok(!textBlocks(denied.requests[0]).some(text => text.includes(token.excluded)));
  const disabled = await execute('rust', 'disabled', { disabled: true, scripted: true, noPath: true });
  assert.equal(instructions(events(disabled.data)).length, 0);
  assert.equal(disabled.sample.workers, 0);
  const bounded = await execute('rust', 'budget', { instructionConfig: { maxSourceBytes: 8 } });
  assert.equal(instructions(events(bounded.data)).length, 0);
  assert.equal(bounded.sample.workers, 1);
  const smallBudget = { instructionConfig: { maxBytes: 310 } };
  const budgetFallback = await execute('rust', 'render-fallback', smallBudget);
  const budgetOriginal = await execute('headless', 'render-fallback-headless', smallBudget);
  assert.equal(budgetFallback.sample.workers, 1);
  assert.deepEqual(instructions(events(budgetFallback.data)).map(comparable),
    instructions(events(budgetOriginal.data)).map(comparable));
  const unicode = join(root, 'unicode-workspace');
  const unicodeFile = '\uFEFF中文 😀\r\nLiteral </system-reminder> delimiter.';
  write(join(unicode, 'AGENTS.md'), unicodeFile);
  const unicodeNative = await execute('rust', 'unicode', { work: unicode });
  const unicodeOriginal = await execute('rust', 'unicode-dsh', { work: unicode, flags: ['--instructions-backend', 'dsh'] });
  assert.equal(unicodeNative.sample.workers, 0);
  assert.deepEqual(unicodeNative.requests, unicodeOriginal.requests);
  assert.deepEqual(instructions(events(unicodeNative.data)).map(comparable), instructions(events(unicodeOriginal.data)).map(comparable));
  const unicodeContext = instructions(events(unicodeNative.data))[0].data.content[0].text;
  assert.ok(unicodeContext.includes(unicodeFile.replace('</system-reminder>', '<\\/system-reminder>')));
  const multiTool = join(root, 'multiple-reads-model.json');
  write(join(cwd, 'second', 'AGENTS.md'), 'Another nested instruction file.');
  write(join(cwd, 'second', 'file.txt'), 'Fixture for the second read.');
  write(multiTool, JSON.stringify([{ calls: ['nested/file.txt', 'second/file.txt'].map(file_path => ({
    name: 'read', arguments: { file_path },
  })) }, { text: chunks }]));
  const multiple = await execute('rust', 'multiple-reads', { scripted: multiTool, flags: ['--allow-tool', 'read'] });
  const multipleDsh = await execute('rust', 'multiple-reads-dsh', {
    scripted: multiTool, flags: ['--allow-tool', 'read', '--instructions-backend', 'dsh'],
  });
  assert.equal(multiple.sample.workers, 1);
  assert.deepEqual(instructions(events(multiple.data)).map(comparable), instructions(events(multipleDsh.data)).map(comparable));
  const resizedData = join(root, 'resized-session');
  const originalBudget = await execute('rust', 'initial-budget', { data: resizedData });
  const changedBudget = await execute('rust', 'updated-budget', {
    data: resizedData, instructionConfig: { maxBytes: 32000 },
  });
  const budgetHistory = instructions(events(changedBudget.data));
  assert.equal(budgetHistory.length, 2);
  assert.ok(budgetHistory.every(event => event.data.source.baseline));
  assert.notEqual(budgetHistory[1].data.source.baselineIdentity, budgetHistory[0].data.source.baselineIdentity);
  assert.ok(originalBudget.requests.length === 1 && changedBudget.requests.length === 1);
  const cancel = await execute('rust', 'cancel', {
    flags: ['--cancel-after-ms', '500', '--instructions-backend', 'rust'], expectedStatus: 130, hold: true,
  });
  assert.equal(events(cancel.data).findLast(event => event.type === 'turn/end').data.reason.kind, 'aborted');

  emptyRuns = { work: empty, home: emptyHome, agents: emptyHome };
  const nodeFree = await execute('rust', 'node-free', { ...emptyRuns, scripted: true, noPath: true });
  assert.equal(nodeFree.sample.workers, 0);
  assert.equal(instructions(events(nodeFree.data)).length, 0);
  write(rootFile, token.root);
  write(local, token.local);
  for (let i = 0; i < warmups + trials; i++) {
    const pair = {};
    for (const kind of i % 2 ? ['headless', 'rust'] : ['rust', 'headless']) {
      const result = await execute(kind, 'bench-' + kind + '-' + i);
      assert.deepEqual(instructions(events(result.data)).map(comparable), initial.map(comparable));
      assert.ok(textBlocks(result.requests[0]).includes(rendered));
      if (kind === 'rust') assert.equal(result.sample.workers, 0);
      pair[kind] = result.sample;
    }
    if (i >= warmups) samples.instructions.push(pair);
  }
  for (let i = 0; i < warmups + trials; i++) {
    const pair = {};
    let previous;
    for (const kind of i % 2 ? ['dsh', 'rust'] : ['rust', 'dsh']) {
      const result = await execute('rust', 'ab-' + kind + '-' + i,
        { flags: ['--instructions-backend', kind] });
      assert.deepEqual(instructions(events(result.data)).map(comparable), initial.map(comparable));
      if (previous) assert.deepEqual(result.requests, previous);
      previous = result.requests;
      assert.equal(result.sample.workers, Number(kind === 'dsh'));
      pair[kind] = result.sample;
    }
    if (i >= warmups) samples.backend.push(pair);
  }
  for (let i = 0; i < warmups + trials; i++) {
    const pair = {};
    for (const kind of i % 2 ? ['control', 'rust'] : ['rust', 'control']) {
      const result = await execute(kind, 'empty-' + kind + '-' + i, emptyRuns);
      assert.equal(result.sample.workers, 0);
      assert.equal(instructions(events(result.data)).length, 0);
      pair[kind] = result.sample;
    }
    if (i >= warmups) samples.empty.push(pair);
  }
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
const quantile = (values, fraction) => values.sort((a, b) => a - b)[Math.ceil(values.length * fraction) - 1];
const summary = rows => Object.fromEntries(Object.keys(rows[0]).map(kind => [kind,
  Object.fromEntries(['elapsedMs', 'firstRequestMs'].map(key => [key, {
    p50: quantile(rows.map(row => row[kind][key]), 0.5), p95: quantile(rows.map(row => row[kind][key]), 0.95),
  }]))]));
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const evidence = {
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, platform: process.platform, arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model,
  cliSha256: sha(candidate), controlCliSha256: sha(control), trials, warmups,
  initialBytesAndSourceMatchOriginal: true, resumeNoDuplicate: true, replacesAndRemoves: true,
  nestedInstructionsFollowAuthorizedToolResult: true, changedWorkingDirectoryReconciled: true,
  authorizedWriteReconciledInSameTurn: true, exportedHistoryReturnsFromHeadless: true,
  junctionCannotReadOutsideProject: true, profileDisableStartsNoNode: true, emptyProfileStartsNoNode: true,
  sourceSizeLimitHonored: true, baselineBudgetChangeReplacesInstructions: true, nativeModelRequestCancellation: true,
  nativeInstructionsWithEmptyPath: true, nodeFallbackRequestMatchesNative: true, constrainedBudgetFallsBack: true,
  unicodeAndReminderEscapingMatchDsh: true, multipleToolResultsFallBack: true,
  summaries: Object.fromEntries(Object.entries(samples).map(([name, rows]) => [name, summary(rows)])),
  samples,
};
const output = JSON.stringify(evidence, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
