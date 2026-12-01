import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [installArg, candidateArg, report, count = '21', controlArg] = process.argv.slice(2);
assert.ok(installArg && candidateArg && report, 'Pass the locked install, CLI and output path.');
const install = resolve(installArg);
const candidate = resolve(candidateArg);
const control = controlArg && resolve(controlArg);
const nativeMcpLabel = process.env.DSHR_BENCH_NATIVE_MCP_LABEL;
assert.ok(nativeMcpLabel === undefined || ['candidate', 'control'].includes(nativeMcpLabel));
const autoMcpLabel = process.env.DSHR_BENCH_AUTO_MCP_LABEL;
assert.ok(autoMcpLabel === undefined || (nativeMcpLabel === undefined && ['candidate', 'control'].includes(autoMcpLabel)));
const originalMcpLabel = process.env.DSHR_BENCH_ORIGINAL_MCP_LABEL;
assert.ok(originalMcpLabel === undefined || (['candidate', 'control'].includes(originalMcpLabel)
  && ![nativeMcpLabel, autoMcpLabel].includes(originalMcpLabel)));
const nativeWebLabel = process.env.DSHR_BENCH_NATIVE_WEB_LABEL;
assert.ok(nativeWebLabel === undefined || ['candidate', 'control'].includes(nativeWebLabel));
const nativeShellLabel = process.env.DSHR_BENCH_NATIVE_SHELL_LABEL;
const shellCandidateBackend = process.env.DSHR_BENCH_SHELL_CANDIDATE ?? 'rust';
assert.ok(['rust', 'auto'].includes(shellCandidateBackend));
assert.ok(nativeShellLabel === undefined || (control && ['candidate', 'control'].includes(nativeShellLabel)
  && process.env.DSHR_BENCH_SHELL_STARTUP === '1'));
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
for (const name of ['dsh', 'dsh-tool-fs', 'dsh-tool-pwsh', 'dsh-tool-web', 'dsh-mcp-client']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const warmups = trials > 1 ? 2 : 0;
const root = await privateShellRoot(join(tmpdir(), 'dshr-mixed-costs-'));
const workspace = join(root, 'workspace');
await mkdir(workspace);
await writeFile(join(workspace, 'sample.txt'), 'fixture-file-text\n');
const digest = value => createHash('sha256').update(value).digest('hex');
const task = 'Run the selected deterministic local tool calls and finish.';
const text = 'fixture-http-text';
const htmlPages = {
  '/page-html': `<main><h1>${text}</h1><p><b>Unicode 中文 🦀</b></p></main>`,
  '/page-html-table': `<table><tr><th>Heading</th></tr><tr><td>${text}</td></tr></table>`,
  '/page-html-complex-table': `<table><tr><th>Heading</th></tr><tr><td><ul><li>${text}</li></ul>
    <table><tr><td>Nested value</td></tr></table></td></tr></table>`,
};
const echo = 'mcp__fixture__echo';
const listResources = 'list_mcp_resources';
const listTemplates = 'list_mcp_resource_templates';
const readResource = 'read_mcp_resource';
const resourceUri = 'fixture://item/main';
const binaryUri = 'fixture://item/binary';
const cachedUri = 'fixture://item/cache';
const echoSchema = { type: 'object', properties: { text: { type: 'string' } }, required: ['text'] };
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(key.toLowerCase())));
Object.assign(env, { DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'),
  DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey });
if (process.env.DSHR_BENCH_MCP_STARTUP === '1') env.DSHR_BENCH_MCP_STARTUP = '1';
if (process.env.DSHR_BENCH_WEB === '1') env.DSHR_BENCH_WEB = '1';
if (process.env.DSHR_BENCH_SHELL_STARTUP === '1') env.DSHR_BENCH_SHELL_STARTUP = '1';
const meter = process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
let active;
const server = createServer(async (req, res) => {
  try {
    const time = performance.now();
    if (req.url === '/page' || Object.hasOwn(htmlPages, req.url)) {
      assert.equal(req.method, 'GET');
      assert.equal(req.headers.authorization, undefined);
      const ms = time - active.started;
      const fromModelRequestMs = ms - active.requests.at(-1);
      if (env.DSHR_BENCH_WEB) assert.ok(Number.isFinite(fromModelRequestMs) && fromModelRequestMs >= 0);
      const html = htmlPages[req.url];
      active.upstream.push({ method: 'http-fetch', ms, responseMs: performance.now() - time,
        ...(env.DSHR_BENCH_WEB && { fromModelRequestMs }) });
      return res.writeHead(200, { 'Content-Type': html ? 'text/html' : 'text/plain' })
        .end(html ?? text);
    }
    if (req.url === '/mcp' && req.method !== 'POST') return res.writeHead(405).end();
    const parts = [];
    for await (const part of req) parts.push(part);
    const body = JSON.parse(Buffer.concat(parts));
    if (req.url === '/mcp') {
      active.upstream.push({ method: body.method, ms: time - active.started, responseMs: performance.now() - time });
      if (body.id === undefined) return res.writeHead(202).end();
      const results = {
        initialize: { protocolVersion: body.params?.protocolVersion, capabilities: { tools: {}, resources: {} },
          serverInfo: { name: 'dshr-cost-fixture', version: '1.0.0' }, instructions: 'Local fixture MCP instructions.' },
        'tools/list': { tools: [{ name: 'echo', description: 'Echo fixture text.', inputSchema: echoSchema }] },
        'tools/call': { content: [{ type: 'text', text: body.params?.arguments?.text }] },
        'resources/list': body.params?.cursor ? { resources: [{ uri: 'fixture://item/next', name: 'Next resource' }] }
          : { resources: [{ uri: resourceUri, name: 'Main resource' }], nextCursor: 'next' },
        'resources/templates/list': { resourceTemplates: [{ uriTemplate: 'fixture://item/{name}', name: 'Fixture template' }] },
        'resources/read': body.params?.uri === cachedUri ? {
          contents: [{ uri: cachedUri, mimeType: 'text/plain', text: 'fixture-cache-text' }],
          ttlMs: 60000, cacheScope: 'public', fixtureExtension: { value: 'fixture-extension-value' },
        } : { contents: body.params?.uri === binaryUri
          ? [{ uri: binaryUri, mimeType: 'application/octet-stream', blob: 'AA==' }]
          : [{ uri: resourceUri, mimeType: 'text/plain', text: 'fixture-resource-text' }] },
      };
      const result = results[body.method];
      assert.ok(result || body.method === 'server/discover', 'Unexpected MCP fixture method ' + body.method);
      return res.writeHead(200, { 'Content-Type': 'application/json' })
        .end(JSON.stringify({ jsonrpc: '2.0', id: body.id, ...(result ? { result }
          : { error: { code: -32601, message: 'Optional discovery unavailable in fixture' } }) }));
    }
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    const { calls, grants } = active.scenario;
    const index = active.requests.length;
    active.requests.push(time - active.started);
    assert.deepEqual((body.tools ?? []).map(tool => tool.name).filter(name => name !== 'count_chars').sort(), [...grants].sort());
    const results = body.messages.flatMap(message => message.content).filter(part => part.type === 'tool_result');
    assert.equal(results.length, index);
    for (const [offset, result] of results.entries()) {
      assert.equal(result.tool_use_id, calls[offset].id);
      assert.notEqual(result.is_error, true, JSON.stringify(result));
      assert.ok(JSON.stringify(result.content).includes(calls[offset].marker), JSON.stringify(result));
    }
    const command = calls[index];
    const input = { ...body, messages: body.messages.map(message => ({
      ...message, content: message.content.filter(part => part.type !== 'tool_result'),
    })) };
    active.toolDeclarations ??= body.tools ?? [];
    active.systemPrompt ??= body.system ?? [];
    res.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(messagesAnswer(input, command ? [command] : 'text', workspace, false, task));
  } catch (error) {
    active.failure = error;
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const origin = 'http://127.0.0.1:' + server.address().port;
env.DEEPSEEK_BASE_URL = origin;
const repeat = (name, create) => [1, 2].map(index => ({ name, id: 'call-' + index, ...create(index) }));
const read = repeat('read', () => ({ args: { file_path: 'sample.txt' }, marker: 'fixture-file-text' }));
const shell = repeat('pwsh', index => ({ args: { command: `Write-Output 'shell-fixture-${index}'`,
  description: 'Print a benchmark marker' }, marker: 'shell-fixture-' + index }));
const mcp = repeat(echo, index => ({ args: { text: 'mcp-fixture-' + index }, marker: 'mcp-fixture-' + index }));
const web = repeat('web_fetch', () => ({ args: { url: origin + '/page' }, marker: text }));
const webHtml = repeat('web_fetch', () => ({ args: { url: origin + '/page-html' }, marker: text }));
const webHtmlTable = repeat('web_fetch', () => ({ args: { url: origin + '/page-html-table' }, marker: text }));
const webHtmlComplexTable = repeat('web_fetch', () => ({ args: { url: origin + '/page-html-complex-table' }, marker: text }));
const glob = { name: 'glob', args: { pattern: '*.txt' }, marker: 'sample.txt' };
const grep = { name: 'grep', args: { pattern: 'fixture-file-text', path: 'sample.txt' }, marker: 'fixture-file-text' };
const codingChain = html => ({
  grants: ['glob', 'grep', 'read', 'web_fetch', echo, 'pwsh'],
  calls: [glob, grep, read[0], html, mcp[0], shell[0]].map((call, index) => ({ ...call, id: 'call-' + (index + 1) })),
});
const scenarios = new Map([
  ['plain', { grants: [], calls: [] }],
  ['nativeRead', { grants: ['read'], calls: read }],
  ['originalRead', { grants: ['read'], calls: read, extra: ['--read-backend', 'dsh'] }],
  ['shellIdle', { grants: ['pwsh'], calls: [] }],
  ['shell', { grants: ['pwsh'], calls: shell }],
  ['sharedShell', { grants: ['read', 'pwsh'], extra: ['--read-backend', 'dsh'],
    calls: [read[0], ...shell].map((call, index) => ({ ...call, id: 'call-' + (index + 1) })) }],
  ['webIdle', { grants: ['web_fetch'], calls: [] }],
  ['web', { grants: ['web_fetch'], calls: web }],
  ['mcp', { grants: [echo], calls: mcp }],
  ['mcpResourceGrant', { grants: [echo, listResources, readResource], calls: mcp }],
  ['mcpResources', { grants: [echo, listResources, readResource], calls: [
    { name: listResources, id: 'call-1', args: { server: 'fixture' }, marker: 'Next resource' },
    { name: readResource, id: 'call-2', args: { server: 'fixture', uri: resourceUri }, marker: 'fixture-resource-text' },
  ] }],
  ['mcpResourceFull', { grants: [echo, listResources, listTemplates, readResource], calls: [
    { name: listResources, id: 'call-1', args: { server: 'fixture', cursor: 'next' }, marker: 'Next resource' },
    { name: listTemplates, id: 'call-2', args: { server: 'fixture' }, marker: 'Fixture template' },
    { name: readResource, id: 'call-3', args: { server: 'fixture', uri: binaryUri }, marker: 'binary resource: 4 base64 characters' },
  ] }],
  ['mcpResourceCache', { grants: [echo, readResource], calls: repeat(readResource, () => ({
    args: { server: 'fixture', uri: cachedUri }, marker: 'fixture-cache-text',
  })) }],
  ['mixedIdle', { grants: ['pwsh', 'web_fetch', echo], calls: [] }],
  ['mixed', { grants: ['pwsh', 'web_fetch', echo], calls: [web[0], mcp[0], web[1]]
    .map((call, index) => ({ ...call, id: 'call-' + (index + 1) })) }],
  ['webHtml', { grants: ['web_fetch'], calls: webHtml }],
  ['webHtmlTable', { grants: ['web_fetch'], calls: webHtmlTable }],
  ['codingChain', codingChain(webHtml[0])],
  ['codingTableChain', codingChain(webHtmlTable[0])],
  ['codingComplexTableChain', codingChain(webHtmlComplexTable[0])],
  ['shellExplicitDsh', { grants: ['pwsh'], calls: [], extra: ['--shell-job-backend', 'dsh'] }],
]);
const names = process.env.DSHR_BENCH_MIXED_CASES?.split(',')
  ?? [...scenarios.keys()].filter(name => !['shellExplicitDsh', 'sharedShell', 'webHtmlTable', 'codingChain', 'codingTableChain',
    'codingComplexTableChain', 'mcpResourceGrant', 'mcpResources', 'mcpResourceFull', 'mcpResourceCache'].includes(name)
    && (nativeWebLabel || name !== 'webHtml'));
assert.ok(names.length > 0 && new Set(names).size === names.length && names.every(name => scenarios.has(name)));
const patch = join(root, 'profile.patch.yml');
await writeFile(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
  { id: 'llm-deepseek', config: { reasoningEffort: 'off' } },
  { id: 'web', config: { fetchProvider: 'http' } }, { id: 'tool-web', config: { fetch: true } },
  { insert: [{ id: 'mcp-fixture', name: '@deepseek-ai/dsh-mcp-client', config: {
    serverName: 'fixture', failOnStartupError: true, reconnect: { enabled: false },
    transport: 'streamable-http', url: origin + '/mcp',
  } }] },
]));
const profile = join(root, 'profile.json');
await writeFile(profile, JSON.stringify({ dshInstall: install, dshProfile: { name: 'headless', home: env.DSH_HOME, patches: [patch] } }));
const metric = (stderr, prefix) => stderr.split(/\r?\n/).filter(line => line.startsWith(prefix))
  .map(line => JSON.parse(line.slice(prefix.length)));
let pwshDeclaration;

async function run(binary, label, name, index) {
  const scenario = scenarios.get(name);
  const mcpMode = !scenario.grants.includes(echo) ? undefined
    : label === originalMcpLabel ? 'dsh' : label === autoMcpLabel ? 'auto' : label === nativeMcpLabel ? 'rust' : undefined;
  const nativeWeb = label === nativeWebLabel && scenario.grants.includes('web_fetch');
  const shellMode = nativeShellLabel && scenario.grants.includes('pwsh') && name !== 'shellExplicitDsh'
    ? label === nativeShellLabel ? shellCandidateBackend : 'dsh' : undefined;
  const data = join(root, `${index}-${label}-${name}`);
  const args = ['headless', '--profile', profile, '--data-dir', data, '--workspace', workspace,
    '--permission-mode', 'read-only', '--approval-policy', 'never', '--reasoning-effort', 'off',
    ...scenario.grants.flatMap(grant => ['--allow-tool', grant]), ...(scenario.extra ?? []),
    ...(mcpMode ? ['--mcp-backend', mcpMode] : []), ...(nativeWeb ? ['--web-fetch-backend', 'rust'] : []),
    ...(shellMode && shellMode !== 'auto' ? ['--shell-tool-backend', shellMode] : []), '--json', '--', task];
  active = { scenario, started: performance.now(), requests: [], upstream: [] };
  const { stdout, stderr } = await exec(meter || binary, meter ? [binary, ...args] : args,
    { cwd: workspace, env, timeout: 20000, maxBuffer: 4 * 1024 * 1024 }).catch(error => {
    throw active.failure ?? error;
  });
  const elapsedMs = performance.now() - active.started;
  if (active.failure) throw active.failure;
  if (name === 'mcpResourceCache') {
    assert.equal(active.upstream.filter(event => event.method === 'resources/read').length, 1);
  }
  if (name === 'shellIdle') pwshDeclaration ??= active.toolDeclarations.find(tool => tool.name === 'pwsh');
  assert.equal(active.requests.length, scenario.calls.length + 1);
  const rows = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  assert.equal(rows.at(-1).reason.kind, 'completed');
  assert.equal(rows.at(-1).text, chunks.join(''));
  const events = await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(rows[0].sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const outputs = events.filter(event => event.type === 'tool/result').map((event, offset) => {
    const call = events[event.sourceEventSeqs[0]];
    assert.equal(call.data.name, scenario.calls[offset].name);
    assert.equal(event.data.message.toolCallId, scenario.calls[offset].id);
    assert.notEqual(event.data.message.isError, true);
    const { content } = event.data.message;
    assert.ok(JSON.stringify(content).includes(scenario.calls[offset].marker));
    return { content, meta: event.data.meta, elapsed: event.time - call.time };
  });
  assert.equal(outputs.length, scenario.calls.length);
  const ipc = metric(stderr, 'DSHR_NODE_IPC ');
  const [processTree] = metric(stderr, 'DSHR_PROCESS_TREE ');
  const [agentPhases] = metric(stderr, 'DSHR_AGENT_PHASES ');
  const [mcpStartup] = metric(stderr, 'DSHR_MCP_STARTUP ');
  const [shellOpen] = metric(stderr, 'DSHR_SHELL_OPEN ');
  const rustShellCalls = stderr.split(/\r?\n/).filter(line => line === 'DSHR_RUST_PWSH').length;
  if (shellMode) {
    const expectsRust = shellMode === 'rust' || (shellMode === 'auto' && name === 'shell');
    assert.equal(rustShellCalls, expectsRust ? scenario.calls.filter(call => call.name === 'pwsh').length : 0);
    if (name === 'shell' || name === 'shellIdle') {
      assert.equal(ipc.length, name === 'shell' && shellMode === 'dsh' ? 1 : 0);
    }
  }
  if (name === 'sharedShell') assert.equal(ipc.length, 1, 'original read and PowerShell share one worker');
  const [webOpen] = metric(stderr, 'DSHR_WEB_OPEN ');
  const webCalls = metric(stderr, 'DSHR_WEB_CALL ');
  if (webOpen) {
    assert.equal(webCalls.length, scenario.calls.filter(call => call.name === 'web_fetch').length);
    for (const value of [webOpen.connectMs, webOpen.totalMs, ...Object.values(webOpen.node),
      ...webCalls.flatMap(call => [call.totalMs, ...Object.values(call.node)])]) {
      assert.ok(Number.isFinite(value) && value >= 0, 'Invalid Web diagnostic duration');
    }
  }
  if (meter) assert.ok(processTree);
  return { elapsedMs, firstRequestMs: active.requests[0], callsMs: outputs.map(result => result.elapsed),
    schemaSha256: digest(JSON.stringify(active.toolDeclarations)),
    systemSha256: digest(JSON.stringify(active.systemPrompt)),
    toolResultSha256: digest(JSON.stringify(outputs.map(({ content, meta }) => ({ content, meta })))),
    upstream: active.upstream, workers: ipc.length, ipc, ...(processTree && { processTree }),
    ...(agentPhases && { agentPhases }),
    ...(mcpStartup && { mcpStartup }), ...(webOpen && { webOpen, webCalls }),
    ...(shellOpen && { shellOpen }),
    ...(shellMode && { shellMode }),
    ...(env.DSHR_BENCH_SHELL_STARTUP && { rustShellCalls }),
    ...(mcpMode && { nativeMcp: mcpMode !== 'dsh', mcpMode }),
    ...(nativeWeb && { nativeWeb: true }),
    ...(process.env.DSHR_BENCH_MIXED_CONTRACT === '1' && { contract: {
      tools: active.toolDeclarations, system: active.systemPrompt,
      outputs: outputs.map(({ content, meta }) => ({ content, meta })),
    } }) };
}

const samples = [];
try {
  for (let index = 0; index < trials + warmups; index++) {
    const round = {};
    const order = names.map((_, offset) => names[(index + offset) % names.length]);
    for (const name of order) {
      const binaries = control ? [['control', control], ['candidate', candidate]] : [['candidate', candidate]];
      if (index % 2) binaries.reverse();
      round[name] = {};
      for (const [label, cli] of binaries) round[name][label] = await run(cli, label, name, index);
      if (control) {
        if (process.env.DSHR_BENCH_MIXED_CONTRACT === '1') {
          assert.deepEqual(round[name].candidate.contract, round[name].control.contract);
        }
        assert.equal(round[name].control.schemaSha256, round[name].candidate.schemaSha256);
        assert.equal(round[name].control.systemSha256, round[name].candidate.systemSha256);
        assert.equal(round[name].control.toolResultSha256, round[name].candidate.toolResultSha256);
      }
    }
    if (index >= warmups) samples.push(round);
  }
} finally {
  server.closeAllConnections();
  server.close();
}
function percentiles(values) {
  if (!values.length) return null;
  const sorted = values.toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(sorted.length * .5) - 1], p95: sorted[Math.ceil(sorted.length * .95) - 1] };
}
const summaries = Object.fromEntries(names.map(name => [name,
  Object.fromEntries(Object.keys(samples[0][name]).map(label => {
    const rows = samples.map(round => round[name][label]);
    const measure = pick => percentiles(rows.map(pick).filter(value => value !== undefined));
    return [label, { elapsedMs: measure(row => row.elapsedMs), firstRequestMs: measure(row => row.firstRequestMs),
      firstCallMs: measure(row => row.callsMs[0]), secondCallMs: measure(row => row.callsMs[1]),
      callsMs: scenarios.get(name).calls.map((call, index) => ({ tool: call.name, ...measure(row => row.callsMs[index]) })),
      loopbackResponseMs: measure(row => row.upstream.reduce((sum, event) => sum + event.responseMs, 0)),
      firstUpstreamMs: measure(row => row.upstream[0]?.ms), workers: measure(row => row.workers),
      peakCommitBytes: measure(row => row.processTree?.peakCommitBytes),
      ...(rows[0].agentPhases && { agentPhases: Object.fromEntries(Object.keys(rows[0].agentPhases)
        .map(name => [name, measure(row => row.agentPhases[name].totalMs)])) }),
      ...(rows[0].mcpStartup && { mcpStartup: Object.fromEntries([
        ['connectMs', row => row.connectMs], ['totalMs', row => row.totalMs],
        ...Object.keys(rows[0].mcpStartup.node).map(key => [key, row => row.node[key]]),
      ].map(([name, pick]) => [name, measure(row => pick(row.mcpStartup))])) }),
      ...(rows[0].shellOpen && { shellOpen: Object.fromEntries([
        ['connectMs', row => row.connectMs], ['totalMs', row => row.totalMs],
        ...Object.keys(rows[0].shellOpen.node).filter(key => typeof rows[0].shellOpen.node[key] === 'number')
          .map(key => [key, row => row.node[key]]),
      ].map(([name, pick]) => [name, measure(row => pick(row.shellOpen))])) }),
      ...(rows[0].shellOpen?.node.importMs && { shellImports: Object.fromEntries(
        Object.keys(rows[0].shellOpen.node.importMs).map(id => [id, measure(row => row.shellOpen.node.importMs[id])])) }),
      ...(rows[0].webOpen && {
        webOpen: Object.fromEntries([
          ['connectMs', row => row.connectMs], ['totalMs', row => row.totalMs],
          ...Object.keys(rows[0].webOpen.node).map(key => [key, row => row.node[key]]),
        ].map(([name, pick]) => [name, measure(row => pick(row.webOpen))])),
        webCalls: rows[0].webCalls.map((_, index) => ({
          ipcTotalMs: measure(row => row.webCalls[index].totalMs),
          toolResolveMs: measure(row => row.webCalls[index].node.resolveMs),
          toolExecuteMs: measure(row => row.webCalls[index].node.executeMs),
          modelRequestToHttpMs: measure(row => row.upstream.filter(item => item.method === 'http-fetch')[index]?.fromModelRequestMs),
        })),
      }),
    }];
  })),
]));
await writeFile(report, JSON.stringify({
  upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5', upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  node: process.version, arch: arch(), windowsBuild: release(), processor: cpus()[0].model,
  cliSha256: digest(await readFile(candidate)), ...(control && { controlCliSha256: digest(await readFile(control)) }),
  trials, warmups, fixedLoopbackModelAndServices: true, originalPersistenceReadback: true,
  ...(pwshDeclaration && { pwshDeclaration }), summaries, samples,
}, null, 2) + '\n');
