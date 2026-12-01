import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { appendFileSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const instructions = 'Fixture namespace instructions with literal {{mcp_marker}}.';
const schema = { type: 'object', properties: { text: { type: 'string' } }, required: ['text'] };
const shared = ['list_mcp_resources', 'list_mcp_resource_templates', 'read_mcp_resource'];
const echo = 'mcp__fixture__echo';
const stdioEcho = 'mcp__stdiofixture__echo';
const hidden = 'mcp__fixture__hidden';
const oddRaw = 'echo.version/🚀';
const odd = 'mcp__fixture__' + oddRaw.replace(/[^A-Za-z0-9_-]/g, '_') + '_'
  + createHash('sha256').update('fixture\0' + oddRaw).digest('hex').slice(0, 12);
const grants = [echo, ...shared];
const uri = 'mcp-fixture://entry/hello';
const isMixedTransport = mode => mode === 'multi-transport' || mode.startsWith('multi-transport-');
const isDualStdio = mode => mode === 'dual-stdio' || mode.startsWith('dual-stdio-');

function serveRpc(record, legacyTask = () => false, { modern = false, dynamic = false,
  legacyDiscovery = false, resourceMode = () => undefined } = {}) {
  const pending = new Map();
  function request(message, reply) {
    const { method, id, params = {} } = message;
    const modernPeer = modern || resourceMode() === 'resource-modern';
    record(method);
    if (method === 'notifications/cancelled') {
      clearTimeout(pending.get(params.requestId));
      pending.delete(params.requestId);
      return;
    }
    if (id === undefined) return;
    const done = result => reply({ jsonrpc: '2.0', id, result });
    switch (method) {
      case 'initialize':
        assert.ok(!modernPeer, 'a modern service must not be initialized as legacy');
        return done({ protocolVersion: params.protocolVersion, capabilities: { tools: dynamic ? { listChanged: true } : {}, resources: {} },
          serverInfo: { name: 'dshr-fixture', version: '1.0.0' }, instructions });
      case 'server/discover':
        if (modernPeer || legacyDiscovery) {
          return done({ resultType: 'complete', supportedVersions: [modernPeer ? '2026-07-28' : '2025-11-25'],
            capabilities: { tools: {}, resources: {} }, instructions, ttlMs: 0, cacheScope: 'public',
            _meta: { 'io.modelcontextprotocol/serverInfo': { name: 'dshr-fixture', version: '1.0.0' } } });
        }
        reply({ jsonrpc: '2.0', id, error: { code: -32601, message: 'Unknown fixture method' } });
        return;
      case 'tools/list':
        if (legacyTask() && params.cursor === undefined) {
          return done({ tools: [{ name: 'hidden', description: 'Read-only diagnostic echo.', inputSchema: schema }], nextCursor: 'legacy-page' });
        }
        return done({ ...(modernPeer && { resultType: 'complete', ttlMs: 0, cacheScope: 'public' }),
          tools: (legacyTask() ? ['echo', oddRaw] : ['echo', 'hidden', oddRaw]).map(name => ({
          name, description: 'Read-only diagnostic echo.', inputSchema: schema,
          ...(legacyTask() && name === 'echo' && { execution: { taskSupport: 'required' } }),
        })) });
      case 'tools/call': {
        const text = params.arguments.text;
        record('tool:' + params.name + ':' + text);
        if (resourceMode() === 'resource-cache' && text === 'invalidate') {
          reply({ jsonrpc: '2.0', method: 'notifications/resources/updated', params: { uri } });
        }
        if (text === 'wait') {
          pending.set(id, setTimeout(() => { pending.delete(id); done({ content: [{ type: 'text', text }] }); }, 20_000));
          return;
        }
        if (text === 'media' || text === 'invalid-image-batch') {
          const image = { type: 'image', mimeType: 'image/png', data: 'AA==' };
          return done({ content: [
            { type: 'text', text: 'before image' }, image,
            ...(text === 'invalid-image-batch' ? [{ ...image, data: 'AB==' }] : []),
            { type: 'resource_link', name: 'Fixture resource', uri },
            { type: 'audio', mimeType: 'audio/wav', data: 'AA==' },
            { type: 'text', text: 'after audio' },
          ] });
        }
        return done({ ...(modernPeer && { resultType: 'complete' }),
          content: [{ type: 'text', text: text === 'reject' ? 'fixture rejected the call' : 'echo ' + text }],
          ...(text === 'reject' && { isError: true }) });
      }
      case 'resources/list':
        record('list:' + (params.cursor ?? 'start'));
        return done(params.cursor === undefined
          ? { resources: [{ uri, name: 'First page' }], nextCursor: 'next-page',
            ...(resourceMode() === 'resource-cache' && { ttlMs: 60_000, firstPageExtra: true }) }
          : { resources: [{ uri: 'mcp-fixture://entry/next', name: 'Second page' }] });
      case 'resources/templates/list':
        return done({ resourceTemplates: [{ uriTemplate: 'mcp-fixture://entry/{name}', name: 'Fixture template' }],
          ...(resourceMode() === 'resource-cache' && { ttlMs: 60_000 }) });
      case 'resources/read':
        assert.equal(params.uri, uri);
        if (resourceMode() === 'resource-cancel') {
          pending.set(id, setTimeout(() => { pending.delete(id); done({ contents: [{ uri, text: 'late' }] }); }, 20_000));
          return;
        }
        if (resourceMode() === 'resource-error') {
          return reply({ jsonrpc: '2.0', id, error: { code: -32002, message: 'Fixture resource error' } });
        }
        return done({ ...(modernPeer && { resultType: 'complete', ttlMs: 0, cacheScope: 'public' }),
          contents: [{ uri, text: '资源内容 🦀', mimeType: 'text/plain' }],
          ...(resourceMode() === 'resource-cache' && { ttlMs: 60_000, extension: { z: 'preserved', blob: 'AA==', a: 1 } }) });
      default:
        reply({ jsonrpc: '2.0', id, error: { code: -32601, message: 'Unknown fixture method' } });
    }
  }
  return { request, close() { for (const task of pending.values()) clearTimeout(task); pending.clear(); } };
}

if (process.argv[2] === '--stdio') {
  assert.ok(!Object.hasOwn(process.env, 'DEEPSEEK_API_KEY'), 'fixture model credentials must not reach the MCP child');
  assert.equal(process.env.DSHR_MCP_FIXTURE_EXPLICIT, 'fixture', 'configured stdio environment must reach the child');
  assert.equal(resolve(process.cwd()).toLowerCase(), resolve(process.argv[5]).toLowerCase());
  const mode = process.argv[4];
  const record = text => appendFileSync(process.argv[3], text + '\n');
  const traceChild = ['stdio-probe-exit', 'stdio-probe-reject', 'stdio-modern', 'stdio-dynamic',
    'stdio-legacy-discovery'].includes(mode) || mode?.endsWith('-hang') || mode?.startsWith('resource-')
    || isMixedTransport(mode) || isDualStdio(mode);
  if (traceChild) {
    const previous = await readFile(process.argv[3], 'utf8').catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return '';
    });
    for (const [, pid] of previous.matchAll(/^pid:(\d+)$/gm)) {
      assert.throws(() => process.kill(Number(pid), 0), { code: 'ESRCH' }, 'prior MCP child still running');
    }
  }
  record('start');
  if (traceChild) record('pid:' + process.pid);
  if (mode === 'stdio-early-exit') process.exit(0);
  const modern = mode === 'stdio-modern';
  const rpc = serveRpc(record, () => mode?.startsWith('legacy-task-'),
    { modern, dynamic: ['stdio-dynamic', 'multi-transport-dynamic'].includes(mode),
      legacyDiscovery: mode === 'stdio-legacy-discovery', resourceMode: () => mode });
  const lines = createInterface({ input: process.stdin });
  let initialized = false;
  let discovered = false;
  if (mode !== 'stdio-startup-hang') {
    lines.on('line', line => {
      const message = JSON.parse(line);
      if (modern || message.method === 'server/discover') {
        assert.equal(message.params?._meta?.['io.modelcontextprotocol/protocolVersion'], '2026-07-28');
      }
      if (message.method === 'server/discover') {
        discovered = true;
        if (mode === 'stdio-probe-exit') {
          record('server/discover');
          process.exit(0);
        }
      }
      if (message.method === 'initialize') {
        assert.ok(!discovered, 'the legacy handshake requires a fresh subprocess');
        assert.equal(message.params.protocolVersion, '2025-11-25');
        initialized = true;
      }
      rpc.request(message, value => process.stdout.write(JSON.stringify(value) + '\n'));
    });
  }
  await once(lines, 'close');
  rpc.close();
  record('close');
  if (mode === 'stdio-startup-hang' || (mode === 'stdio-close-hang' && initialized)) await delay(20_000);
} else {
  const [installArg, cliArg, report, option, repetitions = '21', controlArg] = process.argv.slice(2);
  assert.ok(installArg && cliArg && report);
  const automaticStdioBench = ['--auto-stdio-ab', '--official-auto-stdio-ab'].includes(option);
  const officialStdio = ['--official-stdio-ab', '--official-auto-stdio-ab'].includes(option);
  const officialMixed = option === '--official-mixed-transport-ab';
  const officialDualStdio = option === '--official-dual-stdio-ab';
  const officialResources = option === '--official-resource-ab';
  const officialBench = officialStdio || officialMixed || officialDualStdio || officialResources
    || ['--official-ab', '--official-default-ab'].includes(option);
  const transportBaseline = option === '--transport-baseline';
  const stdioBuildBench = option === '--stdio-build-ab';
  const stdioBench = stdioBuildBench || ['--stdio-ab', '--auto-stdio-ab'].includes(option);
  const autoMixedTransportBench = option === '--mixed-transport-auto-ab';
  const mixedTransportBench = option === '--mixed-transport-ab' || autoMixedTransportBench;
  const dualStdioBench = ['--dual-stdio-ab', '--dual-stdio-auto-ab'].includes(option);
  const autoDualStdioBench = option === '--dual-stdio-auto-ab';
  const groupedBench = dualStdioBench || mixedTransportBench;
  const automaticGroupBench = autoMixedTransportBench || autoDualStdioBench;
  const profileBench = transportBaseline || stdioBench || groupedBench;
  assert.ok(option === undefined || ['--native', '--native-stdio', '--auto-stdio', '--mixed-transport-auto', '--dual-stdio-auto',
    '--resource-ab'].includes(option)
    || officialBench || profileBench);
  const install = resolve(installArg);
  const cli = resolve(cliArg);
  assert.equal(Boolean(controlArg), stdioBuildBench);
  const control = controlArg && resolve(controlArg);
  const require = createRequire(join(install, 'package.json'));
  const version = '0.2.2-rc.5';
  const meter = (officialBench || profileBench) && process.env.DSHR_PROCESS_TREE_EXE;
  for (const name of ['dsh', 'dsh-mcp-client', 'dsh-mcp-resources']) {
    assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
  }
  const parent = await mkdtemp(join(tmpdir(), 'dshr-mcp-'));
  const workspace = join(parent, 'workspace');
  await mkdir(workspace);
  const task = 'Use the read-only MCP fixture tools selected by the test.';
  const commands = [
    [echo, { text: '跨进程 🦀' }, /echo 跨进程 🦀/],
    [shared[0], { server: 'fixture' }, /First page.*Second page/],
    [shared[0], { server: 'fixture', cursor: 'next-page' }, /Second page/],
    [shared[1], { server: 'fixture' }, /Fixture template/],
    [shared[2], { server: 'fixture', uri }, /资源内容 🦀/],
    [echo, { text: 'reject' }, /fixture rejected the call/, true],
  ].map(([name, args, match, failure], index) => ({ id: 'fixture_' + index, name, args, match, failure: Boolean(failure) }));
  const slow = [{ id: 'fixture_wait', name: echo, args: { text: 'wait' } }];
  const media = [
    { id: 'fixture_media', name: echo, args: { text: 'media' }, match: /no attachment store is mounted/ },
    { id: 'fixture_media_invalid', name: echo, args: { text: 'invalid-image-batch' },
      match: /another image in the same result was invalid.*not canonical base64/ },
  ];
  const legacyTask = mode => mode.startsWith('legacy-task-');
  const startupError = mode => ['startup-error', 'forced-redirect', 'stdio-relative-command', 'stdio-early-exit',
    'stdio-startup-hang', 'multi-transport-startup-error', 'dual-stdio-startup-error'].includes(mode);
  async function verifyChildExited(transcript) {
    const lines = (await readFile(transcript, 'utf8')).trim().split(/\r?\n/);
    const pids = lines.filter(line => line.startsWith('pid:')).map(line => Number(line.slice(4)));
    assert.ok(pids.length && pids.every(pid => Number.isInteger(pid) && pid > 0));
    for (const pid of pids) {
      let exited = false;
      for (let attempt = 0; attempt < 20; attempt++) {
        try { process.kill(pid, 0); } catch (error) {
          if (error.code !== 'ESRCH') throw error;
          exited = true;
          break;
        }
        await delay(50);
      }
      assert.ok(exited, 'MCP stdio child still running after CLI exit');
    }
    return lines;
  }
  let active;
  let lastRun;
  const httpRpc = serveRpc(method => active.rpc.push(method), () => legacyTask(active.mode),
    { resourceMode: () => active.mode });
  const server = createServer(async (req, res) => {
    try {
      if (req.url === '/mcp-unavailable') {
        active.rpc.push('unavailable');
        return res.writeHead(503).end();
      }
      if (req.url === '/mcp-redirect') {
        active.rpc.push('redirect:' + req.method);
        return res.writeHead(307, { Location: '/mcp' }).end();
      }
      if (req.url === '/mcp-unexpected') {
        active.rpc.push('redirect-followed-after-dispatch');
        return res.writeHead(500).end();
      }
      const mcp = ['/mcp', '/mcp-catalog-redirect'].includes(req.url);
      if (mcp && req.method === 'DELETE') {
        assert.equal(req.headers['mcp-session-id'], 'fixture-mcp-session');
        active.rpc.push('DELETE');
        return res.writeHead(200).end();
      }
      if (mcp && req.method !== 'POST') return res.writeHead(405).end();
      req.setEncoding('utf8');
      let body = '';
      for await (const piece of req) body += piece;
      const input = JSON.parse(body);
      if (mcp) {
        assert.ok(input.jsonrpc === '2.0');
        if (active.stateful && !['server/discover', 'initialize'].includes(input.method)) {
          assert.equal(req.headers['mcp-session-id'], 'fixture-mcp-session');
        }
        if (req.url === '/mcp-catalog-redirect' && input.method === 'tools/list') {
          active.rpc.push('redirect:tools/list');
          return res.writeHead(307, { Location: '/mcp' }).end();
        }
        if (active.mode === 'call-redirect' && input.method === 'tools/call') {
          active.rpc.push('tools/call', 'tool:echo:redirect');
          return res.writeHead(307, { Location: '/mcp-unexpected' }).end();
        }
        const resourceSse = active.mode === 'resource-cache' && ['tools/call', 'resources/read'].includes(input.method);
        httpRpc.request(input, value => {
          if (active.stateful && input.method === 'initialize') {
            res.setHeader('Mcp-Session-Id', 'fixture-mcp-session');
          }
          if (resourceSse || (active.mode === 'legacy-task-sse' && input.method === 'tools/list')) {
            if (!res.headersSent) {
              res.writeHead(200, { 'Content-Type': 'text/event-stream' });
              res.write(': fixture keepalive\n\n');
            }
            res.write('event: message\ndata: ' + JSON.stringify(value) + '\n\n');
            if (value.id !== undefined) res.end();
          } else {
            res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
          }
        });
        if (input.id === undefined) res.writeHead(202).end();
        return;
      }
      assert.equal(req.url, '/v1/messages');
      assert.equal(req.headers['x-api-key'], fixtureKey);
      assert.ok(JSON.stringify(input.system).includes(instructions), JSON.stringify(input.system));
      const declared = active.grants.map(name => input.tools.find(tool => tool.name === name));
      assert.ok(declared.every(Boolean));
      if (active.engine !== 'original') assert.ok(!input.tools.some(tool => tool.name === hidden));
      const toolResults = input.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result');
      const results = toolResults.filter(block => active.commands.some(call => call.id === block.tool_use_id));
      for (const id of active.priorResults) {
        assert.ok(toolResults.some(result => result.tool_use_id === id), 'resumed history lost MCP tool result ' + id);
      }
      const index = active.requests++;
      if (index === 0) {
        active.firstRequestMs = performance.now() - active.started;
        active.system = input.system;
      }
      assert.equal(results.length, index);
      for (const [i, response] of results.entries()) {
        const command = active.commands[i];
        assert.equal(response.tool_use_id, command.id);
        assert.equal(response.is_error === true, command.failure === true,
          JSON.stringify({ engine: active.engine, mode: active.mode, command: command.name, content: response.content }));
        assert.match(JSON.stringify(response.content), command.match);
      }
      active.declarations = declared;
      const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
        content: message.content.filter(block => block.type !== 'tool_result'),
      })) };
      const answer = messagesAnswer(filtered, index < active.commands.length ? [active.commands[index]] : 'text', workspace, false, task);
      res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
    } catch (error) {
      active.failure = error;
      res.writeHead(400).end();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const endpoint = 'http://127.0.0.1:' + server.address().port;
  const official = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
  const loopbackGuard = new URL('./loopback-only.mjs', import.meta.url).href;
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
      .includes(name.toLowerCase())));

  async function check(engine, transport, mode = 'roundtrip', tools = grants, previous, binary = cli) {
    const root = join(parent, [engine, transport, mode].join('-'));
    await mkdir(root);
    const data = previous?.data ?? join(root, 'sessions');
    const patch = join(root, 'patch.yml');
    const reuseProfile = transport === 'streamable-http' && mode.startsWith('resource-switch-') && previous;
    const profile = reuseProfile ? previous.profile : join(root, 'dshr.json');
    const transcript = join(root, 'stdio.txt');
    const dualStdio = isDualStdio(mode);
    const secondaryTranscript = dualStdio ? join(root, 'stdio-secondary.txt') : transcript;
    const stdioCwd = join(root, 'server');
    if (transport === 'stdio' || isMixedTransport(mode)) await mkdir(stdioCwd);
    const httpPath = ['startup-error', 'multi-transport-startup-error'].includes(mode) ? '/mcp-unavailable' :
      ['catalog-redirect', 'multi-transport-redirect'].includes(mode) ? '/mcp-catalog-redirect' :
      ['startup-redirect', 'forced-redirect'].includes(mode) ? '/mcp-redirect' : '/mcp';
    const stdioCommand = { command: ['stdio-relative-command', 'stdio-path-command'].includes(mode) ? 'node.exe' : process.execPath,
      args: [fileURLToPath(import.meta.url), '--stdio', transcript, mode, stdioCwd], cwd: stdioCwd,
      env: { DSHR_MCP_FIXTURE_EXPLICIT: 'fixture' } };
    const config = { serverName: 'fixture', ...(mode !== 'resource-soft-startup' && { failOnStartupError: true }),
      reconnect: { enabled: mode === 'enabled-reconnect' },
      ...(mode === 'stdio-startup-hang' && { startupTimeoutMs: 600 }),
      ...(mode === 'stdio-close-hang' && { closeTimeoutMs: 350 }),
      ...(transport === 'stdio'
        ? { transport, ...stdioCommand }
        : { transport, url: endpoint + httpPath }) };
    const clients = [{ id: 'mcp-fixture', name: '@deepseek-ai/dsh-mcp-client', config }];
    if (isMixedTransport(mode) || dualStdio) {
      const secondaryMode = { 'dual-stdio-dynamic': 'stdio-dynamic', 'dual-stdio-startup-error': 'stdio-early-exit' }[mode] ?? mode;
      clients.push({ id: 'mcp-stdio-fixture', name: '@deepseek-ai/dsh-mcp-client',
        config: { ...config, serverName: 'stdiofixture', transport: 'stdio', url: undefined, ...stdioCommand,
          args: [fileURLToPath(import.meta.url), '--stdio', secondaryTranscript, secondaryMode, stdioCwd] } });
      if (['multi-transport-redirect', 'multi-transport-startup-error'].includes(mode)) clients.reverse();
    }
    await writeFile(patch, JSON.stringify([
      { id: 'session-title-llm', disabled: true },
      { id: 'agent-instructions', disabled: true },
      { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
      { id: 'llm-deepseek', config: { reasoningEffort: 'off', baseURL: endpoint, apiKeyEnv: 'DSHR_FIXTURE_MODEL_KEY' } },
      ...(mode === 'custom-toolchain' ? [{ id: 'system-prompt', config: { personaPrefix: 'Fixture custom persona.' } }] : []),
      { insert: clients },
    ]));
    const home = join(root, 'home');
    let configured;
    if (engine.startsWith('auto-') || mode === 'switched-dsh') configured = 'auto';
    if (engine === 'native' || (engine === 'auto-native' && mode === 'startup-error')) configured = 'dsh';
    if (!reuseProfile) await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
      dshProfile: { name: 'headless', home, patches: [patch] },
      ...(configured && { plugins: { 'mcp-client': configured } }),
    }));
    const native = ['native', 'auto-native', 'default-native'].includes(engine);
    const dshr = engine !== 'original';
    const secondaryCancelled = ['multi-transport-cancel', 'dual-stdio-cancel'].includes(mode);
    const cancelled = ['cancel', 'resource-cancel'].includes(mode) || secondaryCancelled;
    const stateful = (native && cancelled && transport !== 'stdio')
      || ['catalog-redirect', 'multi-transport-redirect', 'multi-transport-dynamic'].includes(mode);
    let selectedCalls = cancelled ? slow : mode === 'media' ? media : mode === 'hashed-name'
      ? [{ id: 'fixture_hash', name: odd, args: { text: 'hashed' }, match: /echo hashed/ }]
      : commands.filter(call => tools.includes(call.name));
    if (mode === 'resource-cancel') selectedCalls = [commands[4]];
    if (mode === 'resource-cache') {
      selectedCalls = [commands[1], commands[1], commands[2], commands[2], commands[3], commands[3],
        commands[4], commands[4], { ...commands[0], args: { text: 'invalidate' }, match: /echo invalidate/ }, commands[4]]
        .map((call, index) => ({ ...call, id: 'cache_' + index }));
    }
    if (mode === 'resource-error') selectedCalls = [
      { ...commands[4], match: /Fixture resource error/, failure: true },
      { ...commands[4], id: 'fixture_unknown_server', args: { server: 'unavailable', uri },
        match: /unavailable in this agent/, failure: true },
    ];
    const localTaskRejection = legacyTask(mode);
    if (localTaskRejection) selectedCalls = [{
      id: 'fixture_legacy_task', name: echo, args: { text: 'must not be sent' },
      match: /requires task-based execution/, failure: true,
    }];
    if (mode === 'call-redirect') selectedCalls = [{
      id: 'fixture_call_redirect', name: echo, args: { text: 'redirect' },
      match: /MCP tool call failed/, failure: true,
    }];
    if (secondaryCancelled) selectedCalls = [{ ...slow[0], name: stdioEcho }];
    else if (isMixedTransport(mode) || dualStdio) selectedCalls.push({
      id: 'fixture_stdio', name: stdioEcho, args: { text: 'second service' }, match: /echo second service/,
    });
    if (previous) selectedCalls = selectedCalls.map(call => ({ ...call, id: mode + '_' + call.id }));
    const priorResults = (previous?.events ?? []).filter(event => event.type === 'tool/result')
      .map(event => event.data.message.toolCallId);
    active = { engine, mode, stateful, grants: tools, commands: selectedCalls, priorResults, requests: 0, rpc: [] };
    const entry = dshr ? ['headless', '--profile', profile]
      : ['--import', loopbackGuard, official, '--profile', 'headless', '--patch', patch];
    if (engine === 'native') entry.push('--mcp-backend', 'rust');
    if (engine === 'rust') entry.push('--mcp-backend', 'dsh');
    if (engine === 'auto-native' && mode === 'startup-error') entry.push('--mcp-backend', 'auto');
    if (previous) entry.push('--session-id', previous.id);
    if (['ungranted', 'narrow-grant', 'invalid-args', 'resource-ungranted'].includes(mode)) {
      const script = join(root, 'ungranted.json');
      const calls = mode === 'invalid-args' ? [{ name: echo, arguments: { text: 12 } }]
        : mode === 'resource-ungranted' ? [{ name: shared[2], arguments: { server: 'fixture', uri } }]
          : [{ name: hidden, arguments: { text: 'forbidden' } }];
      if (mode === 'narrow-grant') {
        calls.push({ name: echo, arguments: { text: 'allowed' } });
        if (!native) calls.push({ name: 'todo_write', arguments: { todos: [{ content: 'Shared worker check', status: 'completed' }] } });
      }
      await writeFile(script, JSON.stringify([{ calls }, { text: ['checked'] }]));
      entry.push('--script', script);
      if (!['ungranted', 'resource-ungranted'].includes(mode)) entry.push('--allow-tool', echo);
      if (mode === 'narrow-grant' && !native) entry.push('--allow-tool', 'todo_write', '--todo-backend', 'dsh');
    } else if (dshr) {
      entry.push('--model', 'deepseek-flash', ...tools.flatMap(tool => ['--allow-tool', tool]));
    }
    if (cancelled) entry.push('--cancel-after-ms', '1800');
    const isolatedPath = native && !stdioBench && !groupedBench;
    const processEnv = isolatedPath ? Object.fromEntries(Object.entries(env).filter(([name]) => name.toLowerCase() !== 'path')) : env;
    const started = performance.now();
    active.started = started;
    let stdout;
    let stderr;
    let exitCode = 0;
    try {
      const executable = dshr ? binary : process.execPath;
      const args = [...entry, '--json', '--', task];
      ({ stdout, stderr } = await exec(meter || executable, meter ? [executable, ...args] : args,
        { cwd: workspace, env: { ...processEnv, ...(isolatedPath && { Path: '' }),
          DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
          DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: endpoint,
          DSHR_FIXTURE_MODEL_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(server.address().port),
          ...(profileBench && { DSHR_BENCH_MCP_STARTUP: '1' }) },
        timeout: 40_000, maxBuffer: 4 * 1024 * 1024 }));
    } catch (error) {
      if (active.failure) throw active.failure;
      if (!(cancelled || mode === 'stdio-close-hang' || startupError(mode)) || error.code !== 1) throw error;
      stdout = error.stdout;
      stderr = error.stderr;
      exitCode = error.code;
    }
    const elapsedMs = performance.now() - started;
    const final = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
    if (startupError(mode)) {
      assert.equal(exitCode, 1);
      assert.equal(final.type, 'error');
      assert.match(final.message, /mcp|503/i);
      assert.equal(active.requests, 0);
      if (mode === 'stdio-relative-command') {
        assert.match(final.message, /absolute \.exe path/);
        await assert.rejects(readFile(transcript), { code: 'ENOENT' });
      } else if (mode === 'stdio-early-exit') {
        assert.equal((await readFile(transcript, 'utf8')).trim(), 'start');
      } else if (mode === 'stdio-startup-hang') {
        assert.match(final.message, /MCP startup timed out/i);
        await verifyChildExited(transcript);
      } else if (mode !== 'dual-stdio-startup-error') {
        assert.ok(active.rpc.includes(mode === 'forced-redirect' ? 'redirect:POST' : 'unavailable'));
      }
      const groupStartFailure = ['multi-transport-startup-error', 'dual-stdio-startup-error'].includes(mode);
      if (groupStartFailure) {
        const lines = await verifyChildExited(transcript);
        assert.ok(lines.includes('initialize') && lines.at(-1) === 'close');
      }
      if (mode === 'forced-redirect') assert.ok(!active.rpc.includes('initialize'));
      if (native) assert.ok(!stderr.includes('DSHR_NODE_IPC '), stderr);
      return { startupRejected: true, noModelRequest: true, ...(native && { noBackendRetry: true }),
        ...((mode === 'stdio-startup-hang' || groupStartFailure) && { childExited: true }) };
    }
    if (mode === 'stdio-close-hang') {
      assert.equal(exitCode, 1);
      assert.match(stdout + stderr, /MCP connection cleanup was incomplete/);
      const lines = await verifyChildExited(transcript);
      assert.ok(lines.includes('close'), 'server did not see stdin close');
      assert.equal(active.requests, 3);
      return { inputClosed: true, childExited: true, cleanupTimeoutReported: true };
    }
    assert.equal(final.type, 'final');
    assert.equal(final.reason.kind, cancelled ? 'aborted' : 'completed');
    const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
    if (native) assert.equal(workers, 0, stderr);
    if (['auto-original', 'default-original'].includes(engine)) assert.equal(workers, 1, stderr);
    const events = await withDshHistory(install, data, 'zstd', async store => {
      const handle = await store.open(final.sessionId, 'read');
      try { return (await handle.read()).events; } finally { await handle.close(); }
    });
    if (previous) {
      assert.equal(final.sessionId, previous.id);
      assert.deepEqual(events.slice(0, previous.events.length), previous.events);
    }
    lastRun = { data, profile, id: final.sessionId, events };
    const results = events.slice(previous?.events.length ?? 0).filter(event => event.type === 'tool/result').map(({ data }) => ({
      id: data.message.toolCallId, isError: data.message.isError, content: data.message.content, code: data.error?.code,
    }));
    if (['ungranted', 'resource-ungranted'].includes(mode)) {
      assert.equal(active.requests, 0);
      assert.equal(results[0].code, 'TOOL_NOT_FOUND');
      await assert.rejects(readFile(transcript), { code: 'ENOENT' });
      return { noServerStarted: true, toolDenied: true };
    }
    const rpc = dualStdio || transport === 'stdio' && mode.startsWith('resource-') ? await verifyChildExited(transcript)
      : transport === 'stdio' ? (await readFile(transcript, 'utf8')).trim().split(/\r?\n/) : active.rpc;
    const secondaryRpc = isMixedTransport(mode) || dualStdio ? await verifyChildExited(secondaryTranscript) : [];
    if (transport === 'stdio') assert.equal(rpc.at(-1), 'close');
    const modern = ['stdio-modern', 'resource-modern'].includes(mode);
    if (transport === 'stdio' && native) {
      const discover = engine !== 'native';
      assert.equal(rpc.filter(method => method === 'server/discover').length, Number(discover));
      assert.equal(rpc.filter(method => method === 'start').length, discover && !modern ? 2 : 1, rpc.join('\n'));
    }
    assert.ok(rpc.includes('tools/list'));
    const resolvedFallback = engine === 'default-original'
      && ['multi-transport-redirect', 'multi-transport-dynamic', 'dual-stdio-dynamic'].includes(mode);
    assert.equal(rpc.filter(method => method === 'initialize').length, modern ? 0 :
      (mode === 'catalog-redirect' || (mode === 'stdio-dynamic' && engine === 'default-original') || resolvedFallback) ? 2 : 1);
    if (['catalog-redirect', 'multi-transport-redirect'].includes(mode) && engine === 'default-original') {
      assert.ok(rpc.lastIndexOf('initialize') > rpc.indexOf('DELETE'), rpc.join('\n'));
      assert.ok(rpc.indexOf('DELETE') > rpc.indexOf('redirect:tools/list'), rpc.join('\n'));
    }
    if (mode === 'multi-transport-dynamic' && resolvedFallback) {
      assert.ok(rpc.includes('DELETE') && rpc.indexOf('DELETE') < rpc.lastIndexOf('initialize'), rpc.join('\n'));
    }
    if (mode === 'startup-redirect') assert.ok(rpc.includes('redirect:POST'));
    if (mode === 'call-redirect') {
      assert.equal(rpc.filter(method => method === 'tools/call').length, 1);
      assert.ok(!rpc.includes('redirect-followed-after-dispatch'));
    }
    if (secondaryRpc.length) {
      assert.equal(secondaryRpc.filter(method => method === 'initialize').length, resolvedFallback ? 2 : 1);
      assert.equal(secondaryRpc.at(-1), 'close');
    }
    assert.ok(!rpc.some(method => method.startsWith('tool:hidden:')));
    if (mode === 'narrow-grant') {
      assert.equal(results[0].code, 'TOOL_NOT_FOUND');
      assert.equal(results[1].content[0].text, 'echo allowed');
      assert.equal(rpc.filter(method => method.startsWith('tool:')).length, 1);
      if (native) return { allowedToolReachedServer: true, hiddenToolDeniedWithLiveServer: true, noNodeWorker: true };
      assert.equal(results[2].isError, false);
      assert.ok(events.some(event => event.type === 'todo/write'));
      assert.equal(stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length, 1);
      return { allowedToolReachedServer: true, hiddenToolDeniedWithLiveServer: true, sharedWorkerWithOriginalTodo: true };
    } else if (mode === 'invalid-args') {
      assert.equal(results[0].isError, true);
      assert.equal(results[0].code, 'TOOL_ARGS_INVALID');
      assert.ok(!rpc.includes('tools/call'));
      return { argumentsRejectedLocally: true };
    } else if (cancelled) {
      assert.equal(exitCode, 1);
      assert.equal(active.requests, 1);
      assert.equal(results[0].code, 'TOOL_OUTCOME_UNKNOWN');
      const calledTransport = secondaryCancelled ? secondaryRpc : rpc;
      assert.ok(calledTransport.includes('notifications/cancelled'), calledTransport.join('\n'));
      if (stateful) assert.equal(rpc.at(-1), 'DELETE');
    } else {
      assert.equal(active.requests, active.commands.length + 1);
      assert.equal(results.length, active.commands.length);
      const invoked = [...rpc, ...secondaryRpc].filter(method => method.startsWith('tool:'));
      assert.equal(invoked.length, localTaskRejection ? 0 :
        active.commands.filter(command => command.name.startsWith('mcp__')).length);
    }
    const processTree = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
    if (meter) assert.ok(processTree, stderr);
    let startup;
    if (profileBench && !native) {
      const metric = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_MCP_STARTUP '));
      assert.ok(metric, stderr);
      const { connectMs, totalMs, node } = JSON.parse(metric.slice('DSHR_MCP_STARTUP '.length));
      startup = { workerConnectMs: connectMs, totalStartupMs: totalMs, ...node };
      assert.ok(Object.values(startup).every(value => Number.isFinite(value) && value >= 0));
    }
    return { engine, transport, elapsedMs, firstRequestMs: active.firstRequestMs,
      ...(processTree && { peakCommitBytes: JSON.parse(processTree.slice('DSHR_PROCESS_TREE '.length)).peakCommitBytes }),
      ...(startup && { startup }),
      requests: active.requests, declarations: active.declarations, system: active.system, results, workers,
      wireMethods: rpc, ...(native && { noNodeWorker: true }),
      ...(secondaryRpc.length && { secondaryWireMethods: secondaryRpc }),
      ...(cancelled && { exitCode, remoteCancellationObserved: true, ...(stateful && { remoteSessionClosed: true }) }) };
  }

  try {
    const cases = [];
    if (profileBench) {
      const trials = Number(repetitions);
      assert.ok(Number.isSafeInteger(trials) && trials > 0);
      const warmups = trials > 1 ? 2 : 0;
      const samples = [];
      const labels = transportBaseline ? ['stdio', 'streamable-http']
        : stdioBuildBench ? ['control', 'native'] : ['dsh', 'native'];
      const reversed = process.env.DSHR_BENCH_REVERSE_MCP === '1';
      for (let index = 0; index < warmups + trials; index++) {
        const sample = {};
        const order = Boolean(index % 2) === reversed ? labels : labels.toReversed();
        for (const label of order) {
          const engine = stdioBuildBench ? 'default-native'
            : label === 'native' ? (automaticStdioBench || automaticGroupBench ? 'default-native' : 'native')
            : groupedBench && !automaticGroupBench ? 'default-original' : 'rust';
          const transport = transportBaseline ? label : mixedTransportBench ? 'streamable-http' : 'stdio';
          const row = await (groupedBench
            ? check(engine, transport, (dualStdioBench ? 'dual-stdio-sample-' : 'multi-transport-sample-') + index, [echo, stdioEcho])
            : check(engine, transport, 'sample-' + (stdioBuildBench ? label + '-' : '') + index,
              [echo], undefined, label === 'control' ? control : cli));
          assert.equal(row.workers, label === 'native' || stdioBuildBench ? 0 : 1);
          assert.equal(row.requests, groupedBench ? 4 : 3);
          sample[label] = row;
        }
        const [left, right] = labels.map(label => sample[label]);
        assert.deepEqual(left.declarations, right.declarations);
        assert.deepEqual(left.system, right.system);
        assert.deepEqual(left.results, right.results);
        if (index >= warmups) samples.push(Object.fromEntries(order.map(label => {
          const { elapsedMs, firstRequestMs, peakCommitBytes, workers, startup, wireMethods, secondaryWireMethods } = sample[label];
          return [label, { elapsedMs, firstRequestMs, peakCommitBytes, workers, ...startup, wireMethods, secondaryWireMethods }];
        })));
      }
      const summaries = Object.fromEntries(labels.map(label => [label,
        Object.fromEntries(Object.entries(samples[0][label]).filter(([, value]) => Number.isFinite(value)).map(([field]) => {
          const sorted = samples.map(sample => sample[label][field]).toSorted((a, b) => a - b);
          return [field, { p50: sorted[Math.ceil(trials * .5) - 1], p95: sorted[Math.ceil(trials * .95) - 1] }];
        }))]));
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model, trials, warmups,
        selection: stdioBuildBench ? 'default-rust-on-both-builds' : transportBaseline ? 'dsh'
          : automaticStdioBench || automaticGroupBench ? 'dsh-vs-default-rust' : 'dsh-vs-explicit-rust',
        ...(control && { controlCliSha256: createHash('sha256').update(await readFile(control)).digest('hex') }),
        ...(mixedTransportBench && { transports: ['streamable-http', 'stdio'],
          defaultFallback: autoMixedTransportBench ? undefined : 'dsh', stdioChildrenReaped: true }),
        ...(dualStdioBench && { transports: ['stdio', 'stdio'],
          defaultFallback: autoDualStdioBench ? undefined : 'dsh', stdioChildrenReaped: true }),
        reversed, fixedLoopbackModelAndMcpFixture: true,
        sameSelectedToolDeclarationsAndResults: true, originalPersistenceReadback: true, summaries, samples,
      }, null, 2) + '\n');
    } else if (officialBench) {
      const trials = Number(repetitions);
      assert.ok(Number.isSafeInteger(trials) && trials > 0);
      const warmups = trials > 1 ? 2 : 0;
      const engineUnderTest = automaticStdioBench || officialMixed || officialDualStdio || officialResources || option === '--official-default-ab'
        ? 'default-native' : officialStdio ? 'native' : 'auto-native';
      const transport = officialStdio || officialDualStdio ? 'stdio' : 'streamable-http';
      const samples = [];
      const measure = ({ elapsedMs, firstRequestMs, peakCommitBytes, workers }) =>
        ({ elapsedMs, firstRequestMs, peakCommitBytes, workers });
      for (let index = 0; index < warmups + trials; index++) {
        const sample = {};
        const order = index % 2 ? [engineUnderTest, 'original'] : ['original', engineUnderTest];
        for (const engine of order) {
          await delay(125);
          sample[engine] = officialMixed || officialDualStdio
            ? await check(engine, transport, (officialDualStdio ? 'dual-stdio-sample-' : 'multi-transport-sample-') + index,
              [echo, stdioEcho])
            : await check(engine, transport, 'sample-' + index, officialResources ? grants : [echo]);
        }
        assert.deepEqual(sample[engineUnderTest].declarations, sample.original.declarations);
        const visible = results => results.map(({ code, ...result }) => result);
        assert.deepEqual(visible(sample[engineUnderTest].results), visible(sample.original.results));
        if (index >= warmups) samples.push({ stock: measure(sample.original), rust: measure(sample[engineUnderTest]) });
      }
      const summarize = engine => Object.fromEntries(Object.keys(samples[0][engine]).filter(field =>
        samples[0][engine][field] !== undefined).map(field => {
        const sorted = samples.map(sample => sample[engine][field]).toSorted((a, b) => a - b);
        return [field, { p50: sorted[Math.ceil(trials * .5) - 1], p95: sorted[Math.ceil(trials * .95) - 1] }];
      }));
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model, trials, warmups,
        fixedLoopbackModelAndServices: true, sameSelectedToolDeclarationsAndVisibleResults: true,
        mcpSelection: engineUnderTest === 'default-native' ? 'default' : officialStdio ? 'explicit-rust' : 'profile-auto',
        ...((officialStdio || officialResources) && { transport }),
        ...(officialResources && { workload: 'echo, paginated and explicit-cursor resource lists, templates, resource read and rejected echo' }),
        ...(officialMixed && { transports: ['streamable-http', 'stdio'], stdioChildrenReaped: true }),
        ...(officialDualStdio && { transports: ['stdio', 'stdio'], stdioChildrenReaped: true }),
        originalPersistenceReadback: true, summaries: { stock: summarize('stock'), rust: summarize('rust') }, samples,
      }, null, 2) + '\n');
    } else if (option === '--dual-stdio-auto') {
      const transport = 'stdio';
      const tools = [echo, stdioEcho];
      const compare = (actual, reference) => {
        assert.deepEqual(actual.declarations, reference.declarations);
        assert.deepEqual(actual.system, reference.system);
        assert.deepEqual(actual.results, reference.results);
      };
      const reference = await check('rust', transport, 'dual-stdio', tools);
      const automatic = await check('default-native', transport, 'dual-stdio', tools);
      compare(automatic, reference);
      const switched = await check('rust', transport, 'dual-stdio-resume-dsh', tools, lastRun);
      const resumed = await check('default-native', transport, 'dual-stdio-resume-rust', tools, lastRun);
      const visible = results => results.map(({ id, ...result }) => result);
      assert.deepEqual(visible(resumed.results), visible(switched.results));
      const dynamicReference = await check('rust', transport, 'dual-stdio-dynamic', tools);
      const dynamicFallback = await check('default-original', transport, 'dual-stdio-dynamic', tools);
      compare(dynamicFallback, dynamicReference);
      const startupFailure = await check('default-native', transport, 'dual-stdio-startup-error', tools);
      const cancellation = await check('default-native', transport, 'dual-stdio-cancel', tools);
      await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        originalLogReadback: true, sameSessionFallbackAndReadoption: true, stdioChildrenReaped: true,
        reference, automatic, switched, resumed, dynamicFallback, startupFailure, cancellation,
      }, null, 2) + '\n');
    } else if (option === '--mixed-transport-auto') {
      const http = 'streamable-http';
      const tools = [echo, stdioEcho];
      const original = await check('rust', http, 'multi-transport', tools);
      const automatic = await check('default-native', http, 'multi-transport', tools);
      assert.deepEqual(automatic.declarations, original.declarations);
      assert.deepEqual(automatic.system, original.system);
      assert.deepEqual(automatic.results, original.results);
      const switched = await check('rust', http, 'multi-transport-resume-dsh', tools, lastRun);
      const resumed = await check('default-native', http, 'multi-transport-resume-rust', tools, lastRun);
      const visible = results => results.map(({ id, ...result }) => result);
      assert.deepEqual(visible(resumed.results), visible(switched.results));
      const fallback = {};
      for (const mode of ['multi-transport-dynamic', 'multi-transport-redirect']) {
        const reference = await check('rust', http, mode, tools);
        const selected = await check('default-original', http, mode, tools);
        assert.deepEqual(selected.declarations, reference.declarations);
        assert.deepEqual(selected.system, reference.system);
        assert.deepEqual(selected.results, reference.results);
        fallback[mode] = { reference, selected };
      }
      const startupFailure = await check('default-native', http, 'multi-transport-startup-error', tools);
      const cancellation = await check('default-native', http, 'multi-transport-cancel', tools);
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        originalLogReadback: true, sameSessionFallbackAndReadoption: true, stdioChildrenReaped: true,
        original, automatic, switched, resumed, fallback, startupFailure, cancellation,
      }, null, 2) + '\n');
    } else if (option === '--auto-stdio') {
      const stdio = 'stdio';
      const matched = {};
      const assertSurface = (native, original) => {
        assert.deepEqual(native.declarations, original.declarations);
        assert.deepEqual(native.system, original.system);
        assert.deepEqual(native.results, original.results);
      };
      for (const mode of ['roundtrip', 'stdio-probe-reject', 'stdio-probe-exit', 'stdio-modern', 'legacy-task-auto']) {
        const original = await check('rust', stdio, mode, [echo]);
        const rust = await check('default-native', stdio, mode, [echo]);
        assertSurface(rust, original);
        if (mode.startsWith('stdio-')) {
          for (const engine of ['rust', 'default-native']) {
            await verifyChildExited(join(parent, [engine, stdio, mode].join('-'), 'stdio.txt'));
          }
        }
        matched[mode] = { original, rust };
      }
      const explicitAuto = await check('auto-native', stdio, 'profile-auto', [echo]);
      const switched = await check('rust', stdio, 'switched-dsh', [echo], lastRun);
      const resumed = await check('default-native', stdio, 'switched-rust', [echo], lastRun);
      assert.deepEqual(switched.declarations, resumed.declarations);
      assert.deepEqual(switched.results.map(({ id, ...value }) => value), resumed.results.map(({ id, ...value }) => value));
      const fallbacks = {};
      for (const [mode, tools] of [['stdio-dynamic', [echo]], ['stdio-legacy-discovery', [echo]], ['stdio-path-command', [echo]],
        ['enabled-reconnect', [echo]], ['custom-toolchain', [echo]], ['resource-soft-startup', grants]]) {
        const original = await check('rust', stdio, mode, tools);
        const selected = await check('default-original', stdio, mode, tools);
        assertSurface(selected, original);
        const probes = selected.wireMethods.filter(method => method === 'server/discover').length;
        const needsWireFallback = ['stdio-dynamic', 'stdio-legacy-discovery'].includes(mode);
        assert.equal(probes, needsWireFallback ? 2 : 1);
        if (needsWireFallback) {
          await verifyChildExited(join(parent, ['default-original', stdio, mode].join('-'), 'stdio.txt'));
        }
        fallbacks[mode] = { original, selected };
      }
      const mixed = await check('rust', 'streamable-http', 'multi-transport', [echo, stdioEcho]);
      const cancellation = await check('default-native', stdio, 'cancel', [echo]);
      const ungranted = await check('default-native', stdio, 'ungranted', [echo]);
      const narrowGrant = await check('default-native', stdio, 'narrow-grant', [echo]);
      const invalidArguments = await check('default-native', stdio, 'invalid-args', [echo]);
      const startupTimeout = await check('default-native', stdio, 'stdio-startup-hang', [echo]);
      const closeTimeout = await check('default-native', stdio, 'stdio-close-hang', [echo]);
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        originalLogReadback: true, sameSessionFallbackAndReadoption: true, emptyPathForNative: true,
        matchingDeclarationsInstructionsAndResults: true, subprocessExitVerified: true,
        matched, explicitAuto, switched, resumed, fallbacks, mixed, cancellation, ungranted,
        narrowGrant, invalidArguments, startupTimeout, closeTimeout,
      }, null, 2) + '\n');
    } else if (option === '--resource-ab') {
      for (const transport of ['stdio', 'streamable-http']) {
        const original = await check('rust', transport, 'resource-cache');
        const rust = await check('default-native', transport, 'resource-cache');
        assert.deepEqual(rust.declarations, original.declarations);
        assert.deepEqual(rust.system, original.system);
        assert.deepEqual(rust.results, original.results);
        for (const run of [original, rust]) {
          const count = method => run.wireMethods.filter(value => value === method).length;
          assert.equal(count('list:start'), 1, run.wireMethods.join('\n'));
          assert.equal(count('list:next-page'), 3, run.wireMethods.join('\n'));
          assert.equal(count('resources/templates/list'), 1, run.wireMethods.join('\n'));
          assert.equal(count('resources/read'), 2, run.wireMethods.join('\n'));
          assert.match(run.results[0].content[0].text, /"firstPageExtra":true/);
          assert.match(run.results[6].content[0].text, /"extension":\{"z":"preserved","blob":"\[binary resource: 4 base64 characters; available to programmatic callers\]","a":1\}/);
        }
        const cancellation = {
          original: await check('rust', transport, 'resource-cancel', [shared[2]]),
          rust: await check('default-native', transport, 'resource-cancel', [shared[2]]),
        };
        assert.deepEqual(cancellation.rust.results, cancellation.original.results);
        const failures = {
          original: await check('rust', transport, 'resource-error', [shared[2]]),
          rust: await check('default-native', transport, 'resource-error', [shared[2]]),
        };
        assert.deepEqual(failures.rust.results, failures.original.results);
        for (const run of Object.values(failures)) {
          assert.equal(run.wireMethods.filter(method => method === 'resources/read').length, 1);
          assert.ok(run.results.every(result => result.code === 'TOOL_EXECUTION_FAILED'));
        }
        const ungranted = await check('native', transport, 'resource-ungranted', []);
        cases.push({ transport, original, rust, cancellation, failures, ungranted });
      }
      const http = 'streamable-http';
      const initial = await check('default-native', http, 'resource-switch-initial');
      const switched = await check('rust', http, 'resource-switch-dsh', grants, lastRun);
      const resumed = await check('native', http, 'resource-switch-rust', grants, lastRun);
      const visible = results => results.map(({ id, ...result }) => result);
      assert.deepEqual(visible(initial.results), visible(switched.results));
      assert.deepEqual(visible(switched.results), visible(resumed.results));
      const fallbacks = {
        modern: await check('default-original', http, 'resource-modern', [echo, shared[2]]),
        softStartup: await check('default-original', http, 'resource-soft-startup', grants),
        reconnect: await check('default-original', http, 'enabled-reconnect', grants),
        customToolchain: await check('default-original', http, 'custom-toolchain', grants),
        mixedTransport: await check('default-original', http, 'multi-transport', [...grants, stdioEcho]),
      };
      assert.equal(fallbacks.modern.wireMethods.filter(method => method === 'server/discover').length, 2);
      assert.equal(fallbacks.softStartup.wireMethods.filter(method => method === 'server/discover').length, 1);
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        officialLogReadback: true, sameProfileSessionFallbackAndReadoption: true,
        cases, initial, switched, resumed, fallbacks,
      }, null, 2) + '\n');
    } else if (option === '--native-stdio') {
      const stdio = 'stdio';
      const original = await check('rust', stdio, 'roundtrip', [echo]);
      const rust = await check('native', stdio, 'roundtrip', [echo]);
      const initial = lastRun;
      assert.deepEqual(rust.declarations, original.declarations);
      assert.deepEqual(rust.system, original.system);
      assert.deepEqual(rust.results, original.results);
      const switched = await check('rust', stdio, 'switched-dsh', [echo], initial);
      const resumed = await check('native', stdio, 'switched-rust', [echo], lastRun);
      assert.deepEqual(switched.declarations, resumed.declarations);
      assert.deepEqual(switched.results.map(({ id, ...result }) => result), resumed.results.map(({ id, ...result }) => result));
      const cancellation = await check('native', stdio, 'cancel', [echo]);
      const ungranted = await check('native', stdio, 'ungranted', [echo]);
      const narrowGrant = await check('native', stdio, 'narrow-grant', [echo]);
      const invalidArguments = await check('native', stdio, 'invalid-args', [echo]);
      const legacyOriginal = await check('rust', stdio, 'legacy-task-stdio', [echo]);
      const legacyNative = await check('native', stdio, 'legacy-task-stdio', [echo]);
      assert.deepEqual(legacyNative.results, legacyOriginal.results);
      const relativeCommand = await check('native', stdio, 'stdio-relative-command', [echo]);
      const earlyExit = await check('native', stdio, 'stdio-early-exit', [echo]);
      const startupTimeout = await check('native', stdio, 'stdio-startup-hang', [echo]);
      const closeTimeout = await check('native', stdio, 'stdio-close-hang', [echo]);
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
        upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
        cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        originalLogReadback: true, sameSessionFallbackAndReadoption: true,
        original, rust, cancellation, ungranted, narrowGrant, invalidArguments, legacyNative, relativeCommand, earlyExit,
        startupTimeout, closeTimeout,
      }, null, 2) + '\n');
    } else if (option === '--native') {
      const http = 'streamable-http';
      const original = await check('rust', http, 'roundtrip', [echo]);
      const rust = await check('native', http, 'roundtrip', [echo]);
      const defaultNative = await check('default-native', http, 'roundtrip', [echo]);
      assert.deepEqual(defaultNative.results, original.results);
      assert.deepEqual(defaultNative.declarations, original.declarations);
      assert.deepEqual(rust.declarations, original.declarations);
      assert.deepEqual(rust.results, original.results);
      const automatic = await check('auto-native', http, 'roundtrip', [echo]);
      const nativeSession = lastRun;
      assert.deepEqual(automatic.declarations, original.declarations);
      assert.deepEqual(automatic.results, original.results);
      const cancellation = await check('auto-native', http, 'cancel', [echo]);
      const narrowGrant = await check('auto-native', http, 'narrow-grant', [echo]);
      const invalidArguments = await check('auto-native', http, 'invalid-args', [echo]);
      const startupFailure = await check('auto-native', http, 'startup-error', [echo]);
      const defaultStartupFailure = await check('default-native', http, 'startup-error', [echo]);
      const redirects = {
        startup: await check('default-original', http, 'startup-redirect', [echo]),
        catalog: await check('default-original', http, 'catalog-redirect', [echo]),
        forcedRust: await check('native', http, 'forced-redirect', [echo]),
        call: await check('default-native', http, 'call-redirect', [echo]),
      };
      const legacyTasks = {};
      for (const encoding of ['json', 'sse']) {
        const mode = 'legacy-task-' + encoding;
        const legacyOriginal = await check('rust', http, mode, [echo]);
        const legacyNative = await check('default-native', http, mode, [echo]);
        assert.deepEqual(legacyNative.declarations, legacyOriginal.declarations);
        assert.deepEqual(legacyNative.results, legacyOriginal.results);
        legacyTasks[encoding] = { original: legacyOriginal, rust: legacyNative };
      }
      const originalMedia = await check('rust', http, 'media', [echo]);
      const automaticMedia = await check('auto-native', http, 'media', [echo]);
      assert.deepEqual(automaticMedia.results, originalMedia.results);
      const originalFallbacks = {
        resourcesWithSoftStartup: await check('auto-original', http, 'resource-soft-startup', grants),
        reconnect: await check('auto-original', http, 'enabled-reconnect', [echo]),
        customToolchain: await check('auto-original', http, 'custom-toolchain', [echo]),
        explicitOriginalMixedTransports: await check('rust', http, 'multi-transport', [echo, stdioEcho]),
      };
      const oldName = await check('rust', http, 'hashed-name', [odd]);
      const newName = await check('native', http, 'hashed-name', [odd]);
      assert.deepEqual(newName.declarations, oldName.declarations);
      assert.deepEqual(newName.results, oldName.results);
      assert.ok(newName.wireMethods.includes('tool:' + oddRaw + ':hashed'));
      const switched = await check('rust', http, 'switched-dsh', [echo], nativeSession);
      const readopted = await check('auto-native', http, 'switched-rust', [echo], lastRun);
      assert.deepEqual(switched.declarations, readopted.declarations);
      assert.deepEqual(switched.results.map(({ id, ...value }) => value), readopted.results.map(({ id, ...value }) => value));
      await writeFile(resolve(report), JSON.stringify({
        upstreamVersion: version, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
        sameProfileAndToolResults: true, originalLogReadback: true, emptyPathForNative: true, original, rust, automatic, defaultNative,
        profileSelectionAndFlagPrecedence: true,
        originalFallbacks, orderedMediaDiagnosticsMatchOriginal: true,
        cancellation, narrowGrant, invalidArguments, startupFailure, defaultStartupFailure,
        redirects, legacyTasks, hashedNameCompatible: true,
        sameSessionFallbackAndReadoption: true,
      }, null, 2) + '\n');
    } else {
    for (const transport of ['stdio', 'streamable-http']) {
      const original = await check('original', transport);
      const rust = await check('rust', transport);
      const visible = results => results.map(({ code, ...result }) => result);
      assert.deepEqual(visible(rust.results), visible(original.results));
      assert.equal(original.results.at(-1).code, undefined);
      assert.equal(rust.results.at(-1).code, 'TOOL_EXECUTION_FAILED');
      assert.deepEqual(rust.declarations, original.declarations);
      cases.push({ transport, equalModelResultsAndDeclarations: true, original, rust });
    }
    const cancellation = await check('rust', 'stdio', 'cancel');
    const ungranted = await check('rust', 'stdio', 'ungranted');
    const narrowGrant = await check('rust', 'stdio', 'narrow-grant');
    const startupFailure = await check('rust', 'streamable-http', 'startup-error');
    await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
      upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
      cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
      originalLogReadback: true, cases, cancellation, ungranted, narrowGrant, startupFailure }, null, 2) + '\n');
    }
  } finally {
    httpRpc.close();
    server.closeAllConnections();
    server.close();
  }
}
