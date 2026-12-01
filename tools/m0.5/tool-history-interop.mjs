import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { chunks, fixtureKey, messagesAnswer, prompt, searchFile, searchLine, lastSearchLine }
  from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory, writeHistory } from './session-history-fixture.mjs';

const [installArg, candidateArg, report] = process.argv.slice(2);
assert.ok(installArg && candidateArg, 'pass the locked DSH installation and release dshr');
const [install, candidate] = [resolve(installArg), resolve(candidateArg)];
const require = createRequire(join(install, 'package.json'));
const version = require('@deepseek-ai/dsh/package.json').version;
assert.equal(version, '0.2.2-rc.5');
for (const pkg of ['dsh-llm', 'dsh-session', 'dsh-llm-deepseek']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const load = name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const [{ Session, SessionId }, { projectToolUpdates }] = await Promise.all([load('dsh-session'), load('dsh-llm')]);
const headless = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const base = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
await mkdir(base, { recursive: true });
const root = await mkdtemp(join(base, 'dshr-tool-history-'));
const workspace = join(root, 'workspace');
const home = join(root, 'home');
await mkdir(workspace);
await writeFile(join(workspace, searchFile), 'first line\n' + searchLine + '\n' + lastSearchLine);
const session = 'tool-history';
const flash = 'deepseek-flash';
const pro = 'deepseek-v4-pro';
const custom = 'fixture-tool-updates';
const count = 'count_chars';
const cwd = 'working_directory';
const read = 'read';
const readScenario = [{ name: read, id: 'tool_deferred_read', args: { file_path: searchFile, offset: 2, limit: 2 }, property: 'file_path' }];
const resultBlocks = body => body.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result');
const updates = body => body.messages.flatMap(message => message.content)
  .filter(block => ['tool_addition', 'tool_removal'].includes(block.type));
const toolRef = (name, type = 'tool_addition') => ({ type, tool: { type: 'tool_reference', name } });
const headers = events => events.filter(event => event.type === 'request/header');
const deltas = events => events.filter(event => event.type === 'developer/message' && event.data.message.source.kind === 'tool-registry');
const names = body => body.tools.map(tool => [tool.name, tool.defer_loading === true]);
const eventsFor = (model, blocks) => [
  { type: 'message_start', message: { id: 'inactive-fixture', type: 'message', role: 'assistant', model, content: [],
    stop_reason: null, usage: { input_tokens: 5, output_tokens: 0 } } },
  ...blocks, { type: 'message_delta', delta: { stop_reason: 'tool_use' }, usage: { output_tokens: 1 } }, { type: 'message_stop' },
].map(record => `event: ${record.type}\ndata: ${JSON.stringify(record)}\n\n`).join('');

function inactiveFixture(body) {
  const id = 'inactive-directory-call';
  const returned = resultBlocks(body).find(block => block.tool_use_id === id);
  if (returned) {
    assert.equal(returned.is_error, true);
    return messagesAnswer(body);
  }
  return eventsFor(body.model, [
    { type: 'content_block_start', index: 0, content_block: { type: 'tool_use', id, name: cwd, input: {} } },
    { type: 'content_block_delta', index: 0, delta: { type: 'input_json_delta', partial_json: '{}' } },
    { type: 'content_block_stop', index: 0 },
  ]);
}

let exchange, failures, respond;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let raw = '';
    for await (const chunk of request) raw += chunk;
    const body = JSON.parse(raw);
    const answer = respond(body);
    exchange.push(body);
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    failures.push(error.message);
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(environment, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents-home'), DSH_TELEMETRY_MODE: 'DISABLED',
  DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: 'http://127.0.0.1:' + server.address().port });
const native = Object.fromEntries(Object.entries(environment).filter(([name]) => name.toLowerCase() !== 'path'));
native.Path = '';

async function run(label, { data = join(root, label), tools = [], model = flash, stock = false, requests = 1,
  answer = body => messagesAnswer(body), catalogMode, registerRead = false } = {}) {
  let cliArgs;
  if (stock || catalogMode) {
    const patch = join(root, label + '.patch.yml');
    const profile = join(root, label + '.json');
    await writeFile(patch, JSON.stringify([
      { id: 'agent-instructions', disabled: true },
      { id: 'session-title-llm', disabled: true },
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
      { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off',
        ...(catalogMode && { models: [{ id: model, toolUpdate: catalogMode }] }) } },
    ]));
    await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
      dshProfile: { name: 'headless', home, patches: [patch] } }));
    cliArgs = stock ? [headless, '--profile', 'headless', '--patch', patch, '--session-id', session, prompt]
      : ['run', '--profile', profile];
  } else {
    cliArgs = ['run', '--data-dir', data];
  }
  if (!stock) cliArgs.push('--workspace', workspace, '--session', session, '--model', model,
    ...tools.flatMap(tool => ['--allow-tool', tool]), ...(registerRead ? ['--fs-read'] : []), '--', prompt);
  respond = answer;
  exchange = [];
  failures = [];
  const child = spawn(stock ? process.execPath : candidate, cliArgs,
    { cwd: workspace, env: stock ? environment : native, stdio: ['ignore', 'pipe', 'pipe'], timeout: 55000 });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', part => { stderr += part; });
  const [exit, signal] = await once(child, 'close');
  assert.equal(exit, 0, `${label} in ${root} (${signal})\n${stderr}\n${failures.join('\n')}`);
  assert.deepEqual(failures, []);
  assert.equal(stdout.trim(), chunks.join(''));
  assert.equal(exchange.length, requests);
  assert.ok(exchange.every(body => body.model === model));
  if (!stock) assert.doesNotMatch(stderr, /DSHR_NODE_IPC /);
  return { data, requests: exchange };
}

function log(data) {
  const result = spawnSync(candidate, ['history', '--data-dir', data, '--session', session],
    { cwd: workspace, env: native, encoding: 'utf8', timeout: 20000 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}
function matchUpstream(body, saved, capability) {
  const active = headers(saved.events).at(-1).data.header.tools;
  const original = Session.create(SessionId(session), saved.events, saved.header, 0);
  const expected = projectToolUpdates(original.deriveMessages(), active, capability, original.toolHistory());
  assert.deepEqual(body.tools, expected.tools.map(tool => ({ name: tool.name, description: tool.description,
    input_schema: tool.parameters, ...(tool.deferLoading && { defer_loading: true }) })));
  assert.deepEqual(updates(body), expected.messages.filter(message => message.role === 'developer')
    .flatMap(message => message.content).filter(block => block.type === 'tool-addition' || block.type === 'tool-removal')
    .map(block => toolRef(block.toolName, block.type.replace('-', '_'))));
}
const seed = (data, events) => withDshHistory(install, data, 'zstd', store => writeHistory(store, session, workspace, events));

try {
  const initial = await run('flash-initial', { tools: [cwd] });
  const initialLog = log(initial.data);
  assert.deepEqual(names(initial.requests[0]), [[count, false], [cwd, false]]);
  const added = await run('flash-add-read', { data: initial.data, tools: [cwd, read], requests: 2,
    answer: body => messagesAnswer(body, readScenario, workspace) });
  const addition = log(initial.data);
  assert.equal(headers(addition.events).at(-1).data.startsSeries, undefined);
  assert.equal(deltas(addition.events).at(-1).data.headerSeq, headers(addition.events).at(-1).seq);
  for (const body of added.requests) {
    assert.deepEqual(names(body), [[count, false], [cwd, false], [read, true]]);
    assert.deepEqual(body.tools.slice(0, initial.requests[0].tools.length), initial.requests[0].tools);
    assert.deepEqual(updates(body), [toolRef(read)]);
    matchUpstream(body, addition, 'addition-only');
  }
  assert.deepEqual(added.requests[0].messages.slice(0, initial.requests[0].messages.length), initial.requests[0].messages);
  assert.equal(resultBlocks(added.requests[1]).at(-1).tool_use_id, readScenario[0].id);
  assert.match(resultBlocks(added.requests[1]).at(-1).content[0].text, new RegExp(searchLine));

  const removed = await run('flash-remove-directory', { data: initial.data, tools: [read] });
  const removal = log(initial.data);
  assert.equal(headers(removal.events).at(-1).data.startsSeries, true);
  assert.deepEqual(names(removed.requests[0]), [[count, false], [read, false]]);
  assert.deepEqual(updates(removed.requests[0]), []);
  assert.equal(resultBlocks(removed.requests[0]).at(-1).tool_use_id, readScenario[0].id);
  matchUpstream(removed.requests[0], removal, 'addition-only');

  const leading = await run('pro-leading', { data: initial.data, tools: [read], model: pro });
  assert.deepEqual(names(leading.requests[0]), [[count, false], [read, false]]);
  assert.deepEqual(updates(leading.requests[0]), []);
  matchUpstream(leading.requests[0], log(initial.data), undefined);
  const historyBeforeAdoption = log(initial.data).events;
  await run('stock-adopts-rust', { data: initial.data, stock: true });
  const adopted = log(initial.data).events;
  assert.deepEqual(adopted.slice(0, historyBeforeAdoption.length), historyBeforeAdoption);
  assert.equal(adopted.at(-1).data.reason.kind, 'completed');

  const profile = { model: custom, catalogMode: 'in-history' };
  const full = await run('custom-initial', { ...profile, tools: [cwd] });
  const grown = await run('custom-add', { ...profile, data: full.data, tools: [cwd], registerRead: true });
  assert.deepEqual(updates(grown.requests[0]), [toolRef(read)]);
  matchUpstream(grown.requests[0], log(full.data), 'in-history');
  const customRemoval = await run('custom-remove', { ...profile, data: full.data, registerRead: true, requests: 2, answer: inactiveFixture });
  const customLog = log(full.data);
  assert.equal(headers(customLog.events).at(-1).data.startsSeries, undefined);
  assert.deepEqual(updates(customRemoval.requests[0]), [toolRef(read), toolRef(cwd, 'tool_removal')]);
  for (const body of customRemoval.requests) matchUpstream(body, customLog, 'in-history');
  const rejected = customLog.events.findLast(event => event.type === 'tool/result');
  assert.equal(rejected.data.error.code, 'TOOL_NOT_FOUND');

  const legacyInitial = await run('legacy-initial', { tools: [cwd] });
  await run('legacy-add-before-rewrite', { data: legacyInitial.data, tools: [cwd, read] });
  const incomplete = log(legacyInitial.data).events.filter(event => event.type !== 'developer/message')
    .map((event, seq) => ({ ...event, seq }));
  const legacyData = join(root, 'legacy-incomplete');
  await seed(legacyData, incomplete);
  const fallback = await run('legacy-current-tools', { data: legacyData, tools: [cwd, read] });
  assert.deepEqual(names(fallback.requests[0]), [[count, false], [read, false], [cwd, false]]);
  assert.deepEqual(updates(fallback.requests[0]), []);
  matchUpstream(fallback.requests[0], log(legacyData), 'addition-only');

  const priorSchema = structuredClone(initialLog.events);
  headers(priorSchema)[0].data.header.tools.find(tool => tool.name === cwd).description += ' Old fixture schema.';
  const redefinedData = join(root, 'redefined');
  await seed(redefinedData, priorSchema);
  const redeclared = await run('changed-schema', { data: redefinedData, tools: [cwd] });
  const redefined = log(redefinedData);
  assert.equal(headers(redefined.events).at(-1).data.startsSeries, true);
  assert.deepEqual(redeclared.requests[0].tools, initial.requests[0].tools);
  matchUpstream(redeclared.requests[0], redefined, 'addition-only');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}

const result = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: createHash('sha256').update(await readFile(candidate)).digest('hex'), node: process.version,
  leadingToolDeclarationsAndMessagesPrefixEqualOnFlashAddition: true, deferredActivationAndNativeReadResult: true,
  flashRemovalAndSchemaChangeRebuild: true, wireComparedWithOriginalSessionAndLlmProjection: true,
  incompleteHistoryFallback: true, proUsesLeadingDeclarations: true, customInHistoryRemovalAndInactiveCallRejected: true,
  officialAdoptsRustHistory: true, nativeWithEmptyPath: true };
const output = JSON.stringify(result, null, 2) + '\n';
if (report) await writeFile(report, output);
else process.stdout.write(output);
