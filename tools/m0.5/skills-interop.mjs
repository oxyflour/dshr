import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, rmdirSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { setTimeout } from 'node:timers/promises';
import { chunks, fixtureKey, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, cliArg, report, count = '1'] = process.argv.slice(2);
assert.ok(installArg && cliArg);
const installation = resolve(installArg);
const cli = resolve(cliArg);
const help = spawnSync(cli, ['--help'], { encoding: 'utf8', timeout: 10000 });
assert.equal(help.status, 0, help.stderr);
const nativeAvailable = help.stdout.includes('--skill-backend');
const compareBackends = process.env.DSHR_BENCH_SKILL_BACKENDS === '1';
assert.ok(!compareBackends || nativeAvailable);
const pauseMs = Number(process.env.DSHR_BENCH_PAUSE_MS ?? '0');
assert.ok(Number.isSafeInteger(pauseMs) && pauseMs >= 0);
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials >= 1);
const require = createRequire(join(installation, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
for (const pkg of ['dsh-skill', 'dsh-skill-filesystem', 'dsh-tool-skill']) {
  assert.equal(require('@deepseek-ai/' + pkg + '/package.json').version, version);
}
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const root = mkdtempSync(join(parent, 'dshr-skills-'));
const work = join(root, 'project');
const home = join(root, 'dsh-home');
const agents = join(root, 'agents-home');
const custom = join(root, 'custom');
const bundled = join(root, 'bundled');
const empty = join(root, 'empty');
const emptyHome = join(root, 'empty-home');
const outside = join(root, 'outside');
const nodeCli = join(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const write = (path, text) => {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
};
const skill = (name, description, body, flags = '') =>
  '---\nname: ' + name + '\ndescription: ' + description + '\n' + flags + '---\n' + body + '\n';
const projectRoot = join(work, '.dsh', 'skills');
const projectSkill = join(projectRoot, 'fixture', 'SKILL.md');
const projectBody = 'Project fixture instructions with 中文.';
const description = 'The fixture description is longer than the configured catalog cap.';
write(join(work, '.git'), 'fixture marker');
write(projectSkill, skill('fixture', description, projectBody));
write(join(work, '.agents', 'skills', 'shadow.md'), skill('fixture', 'Lower rank', 'Shadow candidate.'));
write(join(projectRoot, 'user.md'), skill('only-user', 'User gesture only', 'User-only content.', 'disable-model-invocation: true\n'));
write(join(projectRoot, 'model.md'), skill('only-model', 'Model invocation only', 'Model-only content.', 'user-invocable: false\n'));
write(join(agents, 'skills', 'global.md'), skill('global', 'Global directory', 'Global fixture content.'));
write(join(custom, 'custom.md'), skill('custom', 'Custom directory', 'Custom fixture content.'));
write(join(bundled, 'bundled.md'), skill('bundled', 'Packaged directory', 'Bundled fixture content.'));
write(join(outside, 'SKILL.md'), skill('escaped', 'Out of scope', 'Must never be sent.'));
for (const directory of [home, empty, emptyHome]) mkdirSync(directory);

const toolCall = 'tool_fixture_skill';
const frame = record => 'event: ' + record.type + '\ndata: ' + JSON.stringify(record) + '\n\n';
function toolResponse(call) {
  return [
    { type: 'message_start', message: { id: 'msg_skill', role: 'assistant', usage: { input_tokens: 9, output_tokens: 0 } } },
    { type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id: call.id ?? toolCall, name: call.name, input: {} } },
    { type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: JSON.stringify(call.input) } },
    { type: 'content_block_stop', index: 0 },
    { type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 5 } },
    { type: 'message_stop' },
  ].map(frame).join('');
}
let receiver;
const errors = [];
const server = createServer(async (request, reply) => {
  const time = performance.now();
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const piece of request) raw += piece;
    const body = JSON.parse(raw);
    receiver.requests.push({ time, body });
    const firstCall = receiver.requests.length === 1 && receiver.call;
    if (firstCall) assert.ok(body.tools.some(tool => tool.name === firstCall.name));
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(firstCall ? toolResponse(firstCall) : messagesAnswer(body));
  } catch (error) {
    errors.push(String(error));
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DSH_TELEMETRY_MODE: 'DISABLED', DEEPSEEK_API_KEY: fixtureKey, DSHR_BENCH_IPC: '1',
  DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port });
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const id = 'skills';
const opts = data => ['--data-dir', data, '--session', id];
function inspect(args) {
  const result = spawnSync(cli, args, { cwd: work, env, encoding: 'utf8', timeout: 20000, maxBuffer: 16 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}
const events = data => {
  const sessions = inspect(['list', '--data-dir', data]);
  assert.equal(sessions.length, 1);
  return inspect(['history', '--data-dir', data, '--session', sessions[0].header.id]).events;
};
const selected = (data, kind) => events(data).filter(event => event.type === 'user/message' && event.data.source.kind === kind).map(event => ({
  content: event.data.content, source: event.data.source,
}));
const catalogs = data => selected(data, 'skill-catalog');
const outputs = data => events(data).filter(event => event.type === 'tool/result' && event.data.message.toolCallId === toolCall)
  .map(event => event.data.message);
const bodyHas = (body, text) => JSON.stringify(body.messages).includes(text);
const requestSchema = body => {
  const tool = body.tools?.find(tool => tool.name === 'skill');
  return tool && { name: tool.name, description: tool.description, input: tool.input_schema };
};
const loadSkill = name => ({ name: 'skill', input: { name } });

async function execute(label, settings = {}) {
  const { original = false, data = join(root, label), resume = false, workspace = work, emptyRoots = false,
    text = prompt, enabled = true, call, status = 0, noPath = false, backend, noInstall = false } = settings;
  const userHome = emptyRoots ? emptyHome : home;
  const agentsHome = emptyRoots ? emptyHome : agents;
  const patch = join(root, label + '.patch.yml');
  const profile = join(root, label + '.json');
  write(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    // The Windows sandbox has its own non-filesystem skill provider.
    { id: 'sandbox', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'skill-filesystem', config: { watch: false, ...(!emptyRoots && { customSkillDirs: [custom], bundledSkillDir: bundled }) } },
    { id: 'tool-skill', config: { catalogDescriptionMaxLength: 36 } },
  ]));
  write(profile, JSON.stringify({ dataDir: data, dshInstall: installation, dshProfile: {
    name: 'headless', home: userHome, patches: [patch],
  } }));
  const local = { ...env, DSH_HOME: userHome, DSH_AGENTS_HOME: agentsHome };
  if (noPath) {
    for (const name of Object.keys(local)) if (name.toLowerCase() === 'path') delete local[name];
    local.Path = '';
  }
  const program = original ? process.execPath : cli;
  const args = original
    ? [nodeCli, '--profile', 'headless', '--patch', patch, ...(resume ? ['--session-id', id] : []), text]
    : ['run', ...(noInstall ? ['--data-dir', data] : ['--profile', profile]), '--workspace', workspace, '--session', id,
      ...(enabled ? ['--allow-tool', 'skill'] : []),
      ...(backend ? ['--skill-backend', backend] : []),
      ...(call && call.name !== 'skill' ? ['--allow-tool', call.name] : []),
      ...(status === 130 ? ['--cancel-after-ms', '20'] : []), '--', text];
  receiver = { requests: [], call };
  let stdout = '', stderr = '';
  const start = performance.now();
  const child = spawn(meter ?? program, meter ? [program, ...args] : args, {
    cwd: workspace, env: local, timeout: 55000, stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [code] = await once(child, 'close');
  const end = performance.now();
  assert.equal(code, status, label + ' at ' + root + '\n' + stderr + '\n' + errors.join('\n'));
  assert.deepEqual(errors, []);
  if (status === 0) assert.equal(stdout.trim(), chunks.join(''), stderr);
  assert.equal(receiver.requests.length, status !== 0 ? 0 : call ? 2 : 1);
  const marker = prefix => stderr.split(/\r?\n/).filter(line => line.startsWith(prefix)).map(line => JSON.parse(line.slice(prefix.length)));
  return { data, requests: receiver.requests.map(exchange => exchange.body), timing: {
    totalMs: end - start, firstMs: receiver.requests[0]?.time - start,
    ...(original ? {} : { workers: marker('DSHR_NODE_IPC ').length }),
    tree: marker('DSHR_PROCESS_TREE ')[0],
  } };
}

const samples = { call: [], empty: [] };
const warmups = trials > 1 ? 2 : 0;
try {
  const initial = await execute('initial', { call: loadSkill('fixture'), noPath: nativeAvailable });
  if (nativeAvailable) assert.equal(initial.timing.workers, 0);
  const stock = await execute('official', { original: true, call: loadSkill('fixture') });
  const baseline = catalogs(initial.data);
  assert.equal(baseline.length, 1);
  assert.deepEqual(catalogs(stock.data), baseline);
  assert.deepEqual(requestSchema(initial.requests[0]), requestSchema(stock.requests[0]));
  assert.ok(!bodyHas(initial.requests[0], projectBody));
  assert.deepEqual(outputs(initial.data)[0].content, outputs(stock.data)[0].content);
  assert.ok(bodyHas(initial.requests[1], projectBody));
  assert.ok(!bodyHas(initial.requests[1], 'Shadow candidate.'));
  assert.deepEqual(baseline[0].source.entries.map(entry => entry.name), ['bundled', 'custom', 'fixture', 'global', 'only-model']);
  const directText = prompt + ' /only-user /only-model /only-user /usr/bin';
  const direct = await execute('direct', { text: directText });
  const directStock = await execute('direct-official', { original: true, text: directText });
  const invocations = selected(direct.data, 'skill-invocation');
  assert.deepEqual(invocations, selected(directStock.data, 'skill-invocation'));
  assert.deepEqual(invocations.map(entry => entry.source.name), ['only-user']);
  assert.ok(bodyHas(direct.requests[0], 'User-only content.'));
  assert.ok(!bodyHas(direct.requests[0], 'Model-only content.'));
  for (const [name, message] of [['only-user', /not available for model invocation/], ['missing', /unknown or no longer available/], ['../bad', /invalid skill name/]]) {
    const failed = await execute('error-' + name.replaceAll('/', '-'), { call: loadSkill(name) });
    assert.equal(outputs(failed.data)[0].isError, true);
    assert.match(outputs(failed.data)[0].content[0].text, message);
  }
  const bundledRun = await execute('bundled-body', { call: loadSkill('bundled') });
  assert.ok(bodyHas(bundledRun.requests[1], 'Bundled fixture content.'));

  await execute('no-change', { data: initial.data });
  assert.equal(catalogs(initial.data).length, 1);
  if (nativeAvailable) {
    const folded = join(custom, 'yaml.md');
    write(folded, '---\r\nname: yaml-skill\r\ndescription: >-\r\n  Quoted &\r\n  folded description\r\nuser-invocable: "yes"\r\ndisable-model-invocation: 0\r\n---\r\n\r\n  YAML skill body  \r\n');
    const yaml = await execute('native-yaml', { call: loadSkill('yaml-skill'), noPath: true });
    const originalYaml = await execute('original-yaml', { backend: 'dsh', call: loadSkill('yaml-skill') });
    assert.equal(yaml.timing.workers, 0);
    assert.deepEqual(yaml.requests, originalYaml.requests);
    unlinkSync(folded);
    for (const input of [{}, { name: 42 }]) {
      const malformed = { name: 'skill', input };
      const nativeArgs = await execute('native-invalid-args-' + Object.keys(input).length, { call: malformed, noPath: true });
      const dshArgs = await execute('original-invalid-args-' + Object.keys(input).length, { call: malformed, backend: 'dsh' });
      assert.deepEqual(nativeArgs.requests, dshArgs.requests);
      assert.equal(outputs(nativeArgs.data)[0].isError, true);
    }
    const originalBridge = await execute('same-session-original', { data: initial.data, backend: 'dsh', call: loadSkill('fixture') });
    assert.equal(originalBridge.timing.workers, 1);
    const nativeAgain = await execute('same-session-native', { data: initial.data, backend: 'rust', call: loadSkill('fixture'), noPath: true });
    assert.equal(nativeAgain.timing.workers, 0);
    assert.deepEqual(catalogs(initial.data), baseline);
    const ambiguous = join(projectRoot, 'a-deliberate-tie.md');
    write(ambiguous, skill('fixture', 'Same-directory fixture', 'Fixture selected by original collation.'));
    const tie = await execute('auto-tie', { call: loadSkill('fixture') });
    const explicit = await execute('original-tie', { backend: 'dsh', call: loadSkill('fixture') });
    assert.equal(tie.timing.workers, 1);
    assert.deepEqual(tie.requests, explicit.requests);
    assert.deepEqual(catalogs(tie.data), catalogs(explicit.data));
    await execute('strict-native-rejects-tie', { backend: 'rust', status: 1 });
    unlinkSync(ambiguous);

    const plainWorkspace = join(root, 'no-install-project');
    const onlySkill = join(plainWorkspace, '.dsh', 'skills', 'plain.md');
    write(join(plainWorkspace, '.git'), 'fixture marker');
    write(onlySkill, skill('plain', 'Standalone skill', 'Works without Node or the DSH installation.'));
    const solo = await execute('standalone', { workspace: plainWorkspace, emptyRoots: true, noPath: true, noInstall: true,
      call: loadSkill('plain') });
    assert.equal(solo.timing.workers, 0);
    assert.ok(bodyHas(solo.requests[1], 'Works without Node or the DSH installation.'));
    unlinkSync(onlySkill);
    await execute('removed-last', { data: solo.data, workspace: plainWorkspace, emptyRoots: true, noPath: true, noInstall: true });
    assert.deepEqual(catalogs(solo.data).map(row => [row.source.update ?? false, row.source.entries.length]), [[false, 1], [true, 0]]);
  }
  const exported = join(root, 'exported');
  inspect(['export-headless', ...opts(initial.data), '--output-data-dir', exported]);
  await execute('adopt', { original: true, data: exported, resume: true });
  await execute('return', { data: exported });
  assert.deepEqual(catalogs(exported), baseline);
  const update = await execute('change-description', { data: initial.data, call: { id: 'tool_skill_update', name: 'write', input: {
    file_path: projectSkill, content: skill('fixture', 'Changed project description', projectBody),
  } } });
  assert.deepEqual(catalogs(update.data).map(record => record.source.update ?? false), [false, true]);
  assert.ok(bodyHas(update.requests[1], 'Changed project description'));
  unlinkSync(projectSkill);
  await execute('remove', { data: initial.data });
  assert.ok(catalogs(initial.data).at(-1).source.entries.some(entry => entry.description === 'Lower rank'));
  write(projectSkill, skill('fixture', description, projectBody));

  const largeBody = 'Unicode 中文 😀 and lines.\n'.repeat(22000).trim();
  const largeSkill = join(projectRoot, 'large.md');
  write(largeSkill, skill('large', 'Large document', largeBody));
  const large = await execute('paged', { call: loadSkill('large') });
  assert.ok(outputs(large.data)[0].content[0].text.includes(largeBody));
  unlinkSync(largeSkill);
  const link = join(projectRoot, 'escape');
  symlinkSync(outside, link, 'junction');
  const blocked = await execute('junction');
  assert.deepEqual(catalogs(blocked.data), baseline);
  assert.ok(!bodyHas(blocked.requests[0], 'escaped'));
  rmdirSync(link);
  await execute('cancel', { status: 130 });
  const emptyCase = { workspace: empty, emptyRoots: true };
  const plain = await execute('without-node', { ...emptyCase, noPath: true });
  assert.equal(plain.timing.workers, 0);
  assert.equal(catalogs(plain.data).length, 0);
  assert.ok(requestSchema(plain.requests[0]));

  for (let i = 0; i < warmups + trials; i++) {
    const pair = {};
    let previous;
    const other = compareBackends ? 'dsh' : 'headless';
    for (const kind of i % 2 ? [other, 'rust'] : ['rust', other]) {
      if (pauseMs) await setTimeout(pauseMs);
      const run = await execute('call-bench-' + kind + '-' + i, { original: kind === 'headless',
        backend: kind === 'dsh' ? 'dsh' : undefined, call: loadSkill('fixture') });
      assert.deepEqual(catalogs(run.data), baseline);
      assert.deepEqual(outputs(run.data)[0].content, outputs(initial.data)[0].content);
      if (kind !== 'headless') assert.equal(run.timing.workers, kind === 'rust' && nativeAvailable ? 0 : 1);
      if (compareBackends && previous) assert.deepEqual(run.requests, previous.requests);
      previous = run;
      pair[kind] = run.timing;
    }
    if (i >= warmups) samples.call.push(pair);
  }
  for (let i = 0; i < warmups + trials; i++) {
    const pair = {};
    for (const kind of i % 2 ? ['disabled', 'enabled'] : ['enabled', 'disabled']) {
      if (pauseMs) await setTimeout(pauseMs);
      const run = await execute('empty-bench-' + kind + '-' + i, { ...emptyCase, enabled: kind === 'enabled' });
      assert.equal(run.timing.workers, 0);
      assert.equal(catalogs(run.data).length, 0);
      assert.equal(Boolean(requestSchema(run.requests[0])), kind === 'enabled');
      pair[kind] = run.timing;
    }
    if (i >= warmups) samples.empty.push(pair);
  }
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}

const quantile = (values, fraction) => values.sort((a, b) => a - b)[Math.ceil(values.length * fraction) - 1];
const summary = rows => Object.fromEntries(Object.keys(rows[0]).map(kind => [kind,
  Object.fromEntries(['totalMs', 'firstMs', ...(meter ? ['peakCommitBytes'] : [])].map(key => [key, {
    p50: quantile(rows.map(row => key === 'peakCommitBytes' ? row[kind].tree[key] : row[kind][key]), 0.5),
    p95: quantile(rows.map(row => key === 'peakCommitBytes' ? row[kind].tree[key] : row[kind][key]), 0.95),
  }]))]));
const result = JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: createHash('sha256').update(readFileSync(cli)).digest('hex'),
  node: process.version, platform: process.platform, arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model,
  workload: 'Fresh CLI processes, the same filesystem skill fixtures and a fixed localhost Messages response. Both profiles disable session-title-llm, agent-instructions and the separate sandbox skill provider.',
  trials, warmups, pauseMs, schemaCatalogAndBodyEqualToHeadless: true, gestureAndModelPolicyVerified: true,
  customAndBundledRootsValidated: true, updatesAndPriorityFallback: true, errorsValidated: true,
  originalReadsAndResumesCatalog: true, largeBodyPaged: true, junctionConfined: true,
  emptyStartsNoNode: true, cancellationBeforeHttp: true,
  ...(nativeAvailable && { fullNativeWithoutNodeOrInstallation: true, originalAndNativeSameSession: true,
    foldedYamlMatchesOriginal: true, invalidArgumentsMatchOriginal: true,
    sameDirectoryTieFallsBackToOriginal: true, nativePublishesEmptyCatalogAfterRemoval: true }),
  ...(compareBackends && { bothRustCliBackendsSendEqualRequests: true }),
  summaries: Object.fromEntries(Object.entries(samples).map(([name, rows]) => [name, summary(rows)])), samples,
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), result);
process.stdout.write(result);
