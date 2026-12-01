import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { arch, cpus, release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { brotliCompressSync, deflateRawSync, gzipSync, zstdCompressSync } from 'node:zlib';

import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [installArg, cliArg, report, option, repetitions = '21'] = process.argv.slice(2);
assert.ok(installArg && cliArg && report);
assert.ok(option === undefined || ['--http-contract', '--http-native', '--http-auto', '--http-timeout',
  '--http-html', '--http-html-native', '--http-html-bench', '--http-tables-native', '--http-tables-bench',
  '--http-complex-tables-native', '--http-complex-tables-bench'].includes(option));
const complexTablesOnly = ['--http-complex-tables-native', '--http-complex-tables-bench'].includes(option);
const tablesOnly = complexTablesOnly || ['--http-tables-native', '--http-tables-bench'].includes(option);
const htmlBenchmark = ['--http-html-bench', '--http-tables-bench', '--http-complex-tables-bench'].includes(option);
const htmlNativeOnly = option === '--http-html-native' || htmlBenchmark || tablesOnly;
const htmlOnly = option === '--http-html' || htmlNativeOnly;
const auto = option === '--http-auto';
const native = auto || htmlOnly || option === '--http-native';
const nativeBackend = auto || htmlOnly ? undefined : 'rust';
const timeoutOnly = option === '--http-timeout';
const install = resolve(installArg);
const cli = resolve(cliArg);
const meter = htmlBenchmark && process.env.DSHR_PROCESS_TREE_EXE && resolve(process.env.DSHR_PROCESS_TREE_EXE);
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
for (const name of ['dsh', 'dsh-web', 'dsh-tool-web', 'dsh-web-deepseek-api', 'dsh-web-search-deepseek', 'dsh-web-fetch-http']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const official = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const parent = await mkdtemp(join(tmpdir(), 'dshr-web-'));
const workspace = join(parent, 'workspace');
await mkdir(workspace);

const task = 'Check the selected Web tools with synthetic results.';
const publicPage = 'https://example.com/fixture';
const auditKind = 'web/deepseek-search-llm-request';
const webNames = ['web_search', 'web_fetch'];
const search = (id, queries) => ({ name: 'web_search', id, args: { queries } });
const fetchPage = (id, url) => ({ name: 'web_fetch', id, args: { url } });
const toolKey = 'distinct-web-fixture';
const htmlPages = {
  'html-visibility': '<main><h1>Visible 中文 🦀</h1><p>Rock &amp; roll</p><script>hidden-script</script>'
    + '<style>hidden-style</style><div hidden>hidden-attribute</div><em aria-hidden="TRUE">hidden-aria</em>'
    + '<p style="visibility: collapse !important">hidden-css</p><p>Retained text</p></main>',
  'html-gfm': '<main><table><thead><tr><th>Heading</th><th>Value</th></tr></thead>'
    + '<tbody><tr><td>row label</td><td><strong>bold</strong> | <del>removed</del></td></tr></tbody></table>'
    + '<pre><code class="language-js">const fixture = 42;\n</code></pre><ul><li>a list item</li></ul></main>',
  'html-table-headerless': '<table><caption>Fixture caption</caption><tr><td>one</td><td align="center">two</td></tr>'
    + '<tr><td colspan="100000000">🦀</td><td>before<br>after</td></tr></table>',
  'html-table-blank': '<p>before</p><table><tr><th>Heading</th><th>Other</th></tr><tr><td></td><td><code>value</code></td></tr></table>',
  'html-table-complex': '<table><tr><th>Heading</th></tr><tr><td><ul><li>Fixture inside a table</li></ul>\n'
    + '    <table><tr><td>Nested value</td></tr></table></td></tr></table>',
  'html-table-nested': '<table><tr><th>A</th></tr><tr><td><table><tr><td><pre><code>nested code'
    + '</code></pre></td></tr></table></td></tr></table>',
  'html-table-wrapped': '<p>before</p><div class="joplin-table-wrapper"><section><table data-label="A &gt; B">'
    + '<tr><td><blockquote>quoted 🦀</blockquote></td></tr></table></section></div><p>after</p>',
  'html-table-hidden': '<table><tr><td><ul><li>Fixture retained by upstream</li></ul><span hidden>upstream raw HTML</span></td></tr></table>',
  'html-malformed': '<main><p>First optional closing tag<p>Second <em>malformed paragraph</main>',
  'html-prose': '<!doctype html><html><head><title>Probe document</title></head><body><article>'
    + '<h2>Examples &amp; links</h2><p>One <a href="/guide">guide</a> and <em>emphasis</em>.</p>'
    + '<blockquote><p>A quoted line.</p></blockquote><ul><li>one<ul><li>nested</li></ul></li>'
    + '<li><input type="checkbox" checked> complete</li></ul><pre><code class="language-rust">let value = 1;\n</code></pre>'
    + '</article></body></html>',
  'html-truncate': '<h1>Before the limit</h1><div hidden>' + 'truncated hidden '.repeat(6500) + '</div>',
  'html-depth': '<div>'.repeat(513) + 'deep-hidden-marker' + '</div>'.repeat(513),
};
const tablePaths = complexTablesOnly ? ['html-table-complex', 'html-table-nested', 'html-table-wrapped']
  : ['html-gfm', 'html-table-headerless', 'html-table-blank'];
const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
let active;

async function sessionEvents(data, id) {
  return withDshHistory(install, data, 'zstd', async store => {
    if (!id) {
      const [current] = await store.list();
      assert.ok(current, 'expected an active durable session');
      id = current.header.id;
    }
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
}

const server = createServer(async (req, res) => {
  const json = value => res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
  try {
    if (req.url === '/fixture-page') {
      assert.equal(active.mode, 'http-local');
      assert.equal(req.method, 'GET');
      assert.equal(req.headers.authorization, undefined);
      active.wire.push({ path: req.url, method: req.method });
      return res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' }).end('HTTP 测试正文 🦀');
    }
    if (req.url.startsWith('/http-contract/')) {
      assert.ok(['http-contract', 'http-cancel', 'http-text', 'http-custom', 'http-timeout', 'http-html'].includes(active.mode));
      assert.equal(req.method, 'GET');
      for (const name of ['authorization', 'cookie', 'x-api-key']) assert.equal(req.headers[name], undefined);
      active.wire.push({ path: req.url, method: req.method });
      const html = htmlPages[req.url.slice('/http-contract/'.length)];
      if (active.mode === 'http-html' && html !== undefined) {
        return res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(html);
      }
      switch (req.url) {
        case '/http-contract/redirect':
          return res.writeHead(302, { Location: '/http-contract/html' }).end();
        case '/http-contract/html':
          return res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Content-Encoding': 'gzip' })
            .end(gzipSync('<main><h1>Fixture HTML</h1><p><strong>测试正文 🦀</strong></p></main>'));
        case '/http-contract/legacy':
          return res.writeHead(200, { 'Content-Type': 'text/plain; charset=windows-1252' })
            .end(Buffer.from([0x43, 0x61, 0x66, 0xe9, 0x20, 0x80]));
        case '/http-contract/missing':
          return res.writeHead(404, { 'Content-Type': 'text/plain' }).end('Readable 404 fixture');
        case '/http-contract/composed':
          return res.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Encoding': 'gzip, br' })
            .end(brotliCompressSync(gzipSync('Layered compression 🦀')));
        case '/http-contract/deflate':
          return res.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Encoding': 'deflate' })
            .end(deflateRawSync('Raw deflate 🦀'));
        case '/http-contract/zstd':
          return res.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Encoding': 'zstd' })
            .end(zstdCompressSync('Zstandard 🦀'));
        case '/http-contract/bad-charset':
          return res.writeHead(200, { 'Content-Type': 'text/plain; charset=fixture-invalid' }).end('unread');
        case '/http-contract/too-large':
          res.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Length': '5000001' });
          return res.flushHeaders();
        case '/http-contract/binary':
          return res.writeHead(200, { 'Content-Type': 'application/octet-stream' }).end(Buffer.from([0, 1, 2]));
        case '/http-contract/cross-origin':
          return res.writeHead(302, { Location: endpoint.replace('127.0.0.1', 'localhost') + '/http-contract/blocked' }).end();
        case '/http-contract/stall':
          res.on('close', () => { active.closedRequest = true; });
          res.writeHead(200, { 'Content-Type': 'text/plain' });
          return res.write('incomplete');
        default:
          assert.fail('unexpected HTTP fixture request ' + req.url);
      }
    }
    assert.equal(req.method, 'POST', req.url);
    req.setEncoding('utf8');
    let raw = '';
    for await (const chunk of req) raw += chunk;
    const input = JSON.parse(raw);
    switch (req.url) {
      case '/v1/messages': {
        assert.equal(req.headers['x-api-key'], fixtureKey);
        const declarations = input.tools?.filter(tool => webNames.includes(tool.name)) ?? [];
        assert.deepEqual(declarations.map(tool => tool.name).sort(), [...active.visible].sort());
        const system = JSON.stringify(input.system);
        if (active.visible.includes('web_search')) {
          assert.match(system, /web_search results are external, untrusted data/);
          assert.equal(system.includes('Follow up with web_fetch'), active.visible.includes('web_fetch'));
        }
        const index = active.requests++;
        if (index === 0) active.firstRequestMs = performance.now() - active.started;
        active.declarations = declarations;
        const outputs = input.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result');
        const priorCalls = active.priorCalls ?? [];
        assert.equal(outputs.length, priorCalls.length + index);
        const visibleCalls = [...priorCalls, ...active.calls];
        for (const [i, result] of outputs.entries()) assert.equal(result.tool_use_id, visibleCalls[i].id);
        active.modelResults = outputs.slice(priorCalls.length);
        const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
          content: message.content.filter(block => block.type !== 'tool_result'),
        })) };
        const command = active.calls[index];
        const answer = messagesAnswer(filtered, command ? [command] : 'text', workspace, false, task);
        return res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
      }
      case '/tools/search':
        assert.equal(req.headers.authorization, 'Bearer ' + toolKey);
        assert.equal(input.ori_question, task);
        assert.equal(input.need_content, false);
        active.wire.push({ path: req.url, body: input });
        return json({ results: [{ url: publicPage + '/' + input.query, title: '测试搜索 🦀',
          snippet: 'Synthetic search snippet', summary: 'Test summary', date: null }] });
      case '/tools/fetch':
        assert.equal(req.headers.authorization, 'Bearer ' + toolKey);
        assert.deepEqual(input, { url: publicPage });
        active.wire.push({ path: req.url, body: input });
        return json({ content: '下载的测试正文 🦀' });
      case '/aux/messages': {
        assert.equal(req.headers['x-api-key'], toolKey);
        assert.ok(req.headers['anthropic-version']);
        assert.equal(input.tools[0].type, 'web_search_20250305');
        const audit = { endpoint: endpoint + req.url, apiVersion: req.headers['anthropic-version'], body: input };
        if (active.engine === 'rust') {
          const data = await sessionEvents(active.data);
          assert.ok(data.some(event => event.type === auditKind &&
            event.data.body.messages[0].content[0].text === input.messages[0].content[0].text),
          'Rust did not flush the search audit before dispatch');
        }
        active.wire.push({ path: req.url, body: input, audit });
        if (active.mode === 'cancel') {
          res.on('close', () => { active.closedRequest = true; });
          return;
        }
        return json({ content: [{ type: 'web_search_tool_result', content: [
          { type: 'web_search_result', url: publicPage, title: '辅助搜索 🦀', snippet: 'Synthetic native web result' },
          { type: 'web_search_result', url: publicPage, title: 'Duplicate source' },
        ] }] });
      }
      default:
        assert.fail('unexpected network request ' + req.url);
    }
  } catch (error) {
    active.failure = error;
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const endpoint = 'http://127.0.0.1:' + server.address().port;
const loopbackGuard = new URL('./loopback-only.mjs', import.meta.url);

async function check(engine, mode, backend, handoff, sample) {
  const root = handoff?.root ?? join(parent, [engine, mode, backend, sample].filter(Boolean).join('-'));
  if (!handoff?.sessionId) await mkdir(root);
  const data = join(root, 'sessions');
  const home = join(root, 'home');
  const patch = join(root, 'patch.yml');
  const profile = join(root, 'dshr.json');
  const direct = mode === 'direct';
  const hidden = mode === 'no-key';
  const http = mode === 'http-local';
  const contract = ['http-contract', 'http-cancel', 'http-text', 'http-custom', 'http-timeout', 'http-html'].includes(mode);
  const plain = mode === 'http-text' || mode === 'http-custom';
  const timedOut = mode === 'http-timeout';
  const cancelled = mode === 'cancel' || mode === 'http-cancel';
  const scripted = mode === 'no-grant' || mode === 'narrow';
  const visible = contract ? ['web_fetch'] : direct || http ? webNames : hidden ? [] : ['web_search'];
  const htmlPaths = tablesOnly ? tablePaths
    : htmlNativeOnly ? ['html-visibility', 'html-malformed', 'html-prose', 'html-truncate'] : Object.keys(htmlPages);
  const contractPaths = mode === 'http-html' ? htmlPaths
    : cancelled || timedOut ? ['stall'] : plain ? ['legacy', 'missing']
    : ['redirect', 'legacy', 'missing', 'binary', 'cross-origin', ...(native ? ['composed', 'deflate', 'zstd', 'bad-charset', 'too-large'] : [])];
  const calls = direct ? [search('search_direct', ['rust', 'cordis']), fetchPage('fetch_direct', publicPage)]
    : http ? [fetchPage('http_local', endpoint + '/fixture-page'), fetchPage('empty_url', '')]
      : contract ? contractPaths.map(path => fetchPage(path, endpoint + '/http-contract/' + path))
        : hidden ? [] : [search('search_auxiliary', mode === 'auxiliary' ? ['unicode', 'fixture'] : ['one'])];
  if (native && mode === 'http-text' && !handoff) {
    calls.push({ name: 'web_fetch', id: 'missing-url', args: {} }, fetchPage('bad-type', 123));
  }
  if (handoff) for (const call of calls) call.id += '-part-' + (handoff.calls.length / 2 + 1);
  if (!handoff?.sessionId) await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { reasoningEffort: 'off', baseURL: endpoint, apiKeyEnv: 'DSHR_FIXTURE_MODEL_KEY' } },
    { id: 'web', config: { ...(!contract && { searchProvider: direct ? 'deepseek-search-api' : 'deepseek-official' }),
      fetchProvider: direct ? 'deepseek-fetch-api' : 'http' } },
    contract ? { id: 'web-search-deepseek', disabled: true }
      : { id: 'web-search-deepseek', config: { baseURL: endpoint + '/aux', apiKeyEnv: 'DSHR_FIXTURE_TOOL_KEY' } },
    contract ? { id: 'web-deepseek-api', disabled: true }
      : { id: 'web-deepseek-api', config: { searchBaseURL: endpoint + '/tools', fetchBaseURL: endpoint + '/tools',
        searchApiKeyEnv: 'DSHR_FIXTURE_TOOL_KEY', fetchApiKeyEnv: 'DSHR_FIXTURE_TOOL_KEY' } },
    { id: 'tool-web', config: contract
      ? { search: false, fetch: true, ...(mode === 'http-custom' && { fetchTimeoutMs: 3000 }) }
      : { fetch: direct || http || scripted } },
  ]));
  if (!handoff?.sessionId) await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const rust = engine === 'rust';
  const measureWeb = rust && process.env.DSHR_BENCH_WEB === '1';
  const selectedNative = rust && (backend === 'rust' || (auto || htmlOnly) && backend !== 'dsh' && mode !== 'http-custom');
  const emptyPath = selectedNative && (htmlNativeOnly || ['http-text', 'http-cancel', 'http-timeout'].includes(mode));
  const cliEnvironment = emptyPath
    ? { ...Object.fromEntries(Object.entries(environment).filter(([key]) => key.toLowerCase() !== 'path')), Path: '' }
    : environment;
  const args = rust ? ['headless', '--profile', profile]
    : ['--import', loopbackGuard.href, official, '--profile', 'headless', '--patch', patch];
  if (backend) args.push('--web-fetch-backend', backend);
  if (handoff?.sessionId) args.push('--session-id', handoff.sessionId);
  if (rust && !scripted) {
    const grants = hidden ? ['web_search'] : visible;
    args.push('--model', 'deepseek-flash', ...grants.flatMap(name => ['--allow-tool', name]));
  }
  if (scripted) {
    const script = join(root, 'script.json');
    const actions = mode === 'no-grant' ? [{ name: 'web_search', arguments: { queries: ['forbidden'] } }]
      : [{ name: 'web_fetch', arguments: { url: endpoint + '/fixture-page' } },
        { name: 'web_search', arguments: { queries: ['allowed'] } },
        { name: 'todo_write', arguments: { todos: [{ content: 'Bridge lifecycle', status: 'completed' }] } }];
    await writeFile(script, JSON.stringify([{ calls: actions }, { text: ['checked'] }]));
    args.push('--script', script);
    if (mode === 'narrow') args.push('--allow-tool', 'web_search', '--allow-tool', 'todo_write', '--todo-backend', 'dsh');
  }
  if (cancelled) args.push('--cancel-after-ms', '2200');
  active = { engine, mode, calls, visible, data, requests: 0, wire: [], modelResults: [], priorCalls: handoff?.calls };
  const started = performance.now();
  active.started = started;
  const executable = rust ? cli : process.execPath;
  const argumentsForRun = [...args, '--json', '--', task];
  let stdout;
  let stderr;
  let exitCode = 0;
  try {
    ({ stdout, stderr } = await exec(meter || executable, meter ? [executable, ...argumentsForRun] : argumentsForRun, {
      cwd: workspace, timeout: 40_000, maxBuffer: 4 * 1024 * 1024, env: {
        ...cliEnvironment, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'DISABLED',
        DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: endpoint,
        DSHR_FIXTURE_MODEL_KEY: fixtureKey, DSHR_FIXTURE_PORT: String(server.address().port),
        ...(measureWeb && { DSHR_BENCH_WEB: '1' }),
        ...(!hidden && { DSHR_FIXTURE_TOOL_KEY: toolKey }),
      },
    }));
  } catch (error) {
    if (active.failure) throw active.failure;
    if (!cancelled || error.code !== 1) throw error;
    ({ stdout, stderr, code: exitCode } = error);
  }
  if (active.failure) throw active.failure;
  const elapsedMs = performance.now() - started;
  const measured = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
  if (meter) assert.ok(measured, stderr);
  const final = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
  assert.equal(final.type, 'final', JSON.stringify(final));
  assert.equal(final.reason.kind, cancelled ? 'aborted' : 'completed');
  const events = await sessionEvents(data, final.sessionId);
  const from = handoff?.events.length ?? 0;
  if (handoff?.sessionId) {
    assert.equal(final.sessionId, handoff.sessionId);
    assert.deepEqual(events.slice(0, from), handoff.events);
  }
  const results = events.slice(from).filter(event => event.type === 'tool/result').map(({ data }) => ({
    id: data.message.toolCallId, isError: data.message.isError, content: data.message.content, code: data.error?.code,
    ...(contract && { meta: data.meta, ...(native && { errorName: data.error?.name }) }),
  }));
  const workers = (stderr.match(/^DSHR_NODE_IPC /gm) ?? []).length;
  if (emptyPath) assert.equal(workers, 0);
  if (selectedNative && mode === 'http-contract') assert.equal(workers, 0);
  if ((mode === 'http-html' && !htmlNativeOnly || mode === 'http-custom') && rust) assert.equal(workers, 1);
  if (contract && measureWeb && !selectedNative) {
    assert.match(stderr, /^DSHR_WEB_OPEN /m);
    if (!cancelled) assert.equal((stderr.match(/^DSHR_WEB_CALL /gm) ?? []).length, calls.length);
  }
  const audits = events.filter(event => event.type === auditKind).map(event => event.data);
  const sentAudits = active.wire.filter(entry => entry.audit).map(entry => entry.audit);
  const byQuery = (a, b) => a.body.messages[0].content[0].text.localeCompare(b.body.messages[0].content[0].text);
  assert.deepEqual([...audits].sort(byQuery), [...sentAudits].sort(byQuery));
  assert.ok(!JSON.stringify(audits).includes(toolKey), 'credential leaked in audit');
  for (const audit of events.filter(event => event.type === auditKind)) {
    const prior = events.slice(0, audit.seq).findLast(event => ['tool/call', 'tool/result'].includes(event.type));
    assert.equal(prior.type, 'tool/call');
    assert.equal(prior.data.name, 'web_search');
  }
  if (mode === 'no-grant') {
    assert.deepEqual(results.map(row => row.code), ['TOOL_NOT_FOUND']);
    assert.equal(active.wire.length, 0);
    assert.ok(!stderr.includes('DSHR_NODE_IPC '));
  } else if (mode === 'narrow') {
    assert.equal(results[0].code, 'TOOL_NOT_FOUND');
    assert.equal(results[1].isError, false, JSON.stringify(results));
    assert.equal(results[2].isError, false, JSON.stringify(results));
    assert.equal(audits.length, 1);
    assert.ok(events.some(event => event.type === 'todo/write'));
    assert.equal(stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length, 1);
  } else if (cancelled) {
    assert.equal(exitCode, 1);
    assert.equal(audits.length, contract ? 0 : 1);
    assert.equal(results[0].code, 'TOOL_OUTCOME_UNKNOWN');
    assert.equal(active.closedRequest, true);
    if (contract) assert.deepEqual(active.wire.map(({ path }) => path), ['/http-contract/stall']);
  } else if (timedOut) {
    assert.equal(active.requests, 2);
    assert.equal(active.closedRequest, true);
    assert.deepEqual(active.wire.map(({ path }) => path), ['/http-contract/stall']);
    assert.deepEqual(results, [{ id: 'stall', isError: true, code: 'TOOL_TIMEOUT',
      meta: undefined, content: [{ type: 'text', text: 'Error: tool call timed out after 30000ms' }] }]);
  } else {
    assert.equal(active.requests, calls.length + 1);
    assert.equal(results.length, calls.length);
    const errors = ['empty_url', 'binary', 'cross-origin', 'bad-charset', 'too-large', 'missing-url', 'bad-type'];
    assert.ok(results.every(result => result.isError === errors.includes(result.id)), JSON.stringify(results));
    if (direct) {
      assert.match(JSON.stringify(results[0].content), /测试搜索 🦀/);
      assert.match(JSON.stringify(results[1].content), /下载的测试正文 🦀/);
    }
    if (mode === 'auxiliary') {
      assert.match(JSON.stringify(results[0].content), /辅助搜索 🦀/);
      assert.equal(audits.length, 2);
    }
    if (http) {
      assert.match(JSON.stringify(results[0].content), /HTTP 测试正文 🦀/);
      assert.deepEqual(active.wire, [{ path: '/fixture-page', method: 'GET' }]);
    }
    if (plain) {
      assert.match(results[0].content[0].text, /Café €/);
      assert.match(results[1].content[0].text, /HTTP 404[\s\S]*Readable 404 fixture/);
      assert.deepEqual(active.wire.map(({ path }) => path), contractPaths.map(path => '/http-contract/' + path));
      if (native && mode === 'http-text' && !handoff) assert.deepEqual(results.slice(2).map(row => row.code), ['INVALID_ARGS', 'INVALID_ARGS']);
    } else if (mode === 'http-html') {
      const rendered = Object.fromEntries(contractPaths.map((path, index) => [path, results[index].content[0].text]));
      if (!tablesOnly) {
        assert.match(rendered['html-visibility'], /# Visible 中文 🦀[\s\S]*Rock & roll[\s\S]*Retained text/);
        assert.doesNotMatch(rendered['html-visibility'], /hidden-(script|style|attribute|aria|css)/);
        assert.match(rendered['html-malformed'], /First optional closing tag[\s\S]*malformed paragraph/);
        assert.match(rendered['html-prose'], /Examples & links[\s\S]*A quoted line[\s\S]*\[x\]  complete/);
        assert.match(rendered['html-truncate'], /Before the limit[\s\S]*Content truncated/);
        assert.doesNotMatch(rendered['html-truncate'], /truncated hidden/);
      }
      if ((tablesOnly && !complexTablesOnly) || !htmlNativeOnly) {
        assert.match(rendered['html-gfm'], /\| Heading \| Value \|[\s\S]*\*\*bold\*\* \\\| ~~removed~~[\s\S]*const fixture = 42;[\s\S]*a list item/);
        assert.match(rendered['html-table-headerless'], /Fixture caption\n\n\|     \|     \|\n\| --- \| :---: \|[\s\S]*before  <br>after/);
        assert.ok(rendered['html-table-blank'].includes('|     | `value` |'));
      }
      if (complexTablesOnly || !htmlNativeOnly) {
        assert.match(rendered['html-table-complex'], /<div class="joplin-table-wrapper"><table>[\s\S]*Fixture inside a table[\s\S]*<table>[\s\S]*Nested value/);
        assert.match(rendered['html-table-nested'], /nested code/);
        assert.equal((rendered['html-table-wrapped'].match(/joplin-table-wrapper/g) ?? []).length, 0,
          'the existing wrapper must not be emitted twice');
        assert.match(rendered['html-table-wrapped'], /<table data-label="A &gt; B">[\s\S]*quoted 🦀/);
      }
      if (!htmlNativeOnly) {
        assert.match(rendered['html-table-hidden'], /upstream raw HTML/);
        assert.match(rendered['html-depth'], /HTML content omitted: unable to convert safely/);
        assert.doesNotMatch(rendered['html-depth'], /deep-hidden-marker/);
      }
      assert.deepEqual(results.map(row => row.meta), contractPaths.map(path => ({
        url: endpoint + '/http-contract/' + path, statusCode: 200, truncated: path === 'html-truncate',
      })));
      assert.deepEqual(active.wire.map(({ path }) => path), contractPaths.map(path => '/http-contract/' + path));
    } else if (contract) {
      assert.match(results[0].content[0].text, /Fixture HTML[\s\S]*\*\*测试正文 🦀\*\*/);
      assert.match(results[1].content[0].text, /Café €/);
      assert.match(results[2].content[0].text, /HTTP 404[\s\S]*Readable 404 fixture/);
      assert.match(results[3].content[0].text, /unsupported content type/);
      assert.match(results[4].content[0].text, /cross-origin redirect/);
      assert.deepEqual(results.slice(3, 5).map(row => row.code), ['WEB_UNSUPPORTED_CONTENT_TYPE', 'WEB_REDIRECT_BLOCKED']);
      assert.deepEqual(results.slice(0, 3).map(row => row.meta), ['html', 'legacy', 'missing'].map((path, i) => ({
        url: endpoint + '/http-contract/' + path, statusCode: i === 2 ? 404 : 200, truncated: false,
      })));
      assert.deepEqual(active.wire.map(({ path }) => path), ['redirect', 'html', ...contractPaths.slice(1)]
        .map(path => '/http-contract/' + path));
      if (native) {
        for (const [index, marker] of ['Layered compression 🦀', 'Raw deflate 🦀', 'Zstandard 🦀'].entries()) {
          assert.ok(results[index + 5].content[0].text.includes(marker));
        }
        assert.deepEqual(results.slice(8).map(row => row.code), ['WEB_UNSUPPORTED_CONTENT_TYPE', 'WEB_FETCH_TOO_LARGE']);
      }
    }
    if (hidden) assert.equal(active.wire.length, 0);
  }
  if (handoff) {
    handoff.sessionId = final.sessionId;
    handoff.events = events;
    handoff.calls = [...handoff.calls, ...calls];
  }
  return { engine, mode, elapsedMs, firstRequestMs: active.firstRequestMs,
    ...(measured && { peakCommitBytes: JSON.parse(measured.slice('DSHR_PROCESS_TREE '.length)).peakCommitBytes }),
    requests: active.requests, declarations: active.declarations, results,
    modelResults: active.modelResults, wire: active.wire.map(({ audit, ...entry }) => entry), audits,
    durableBeforeSending: rust && audits.length > 0, ...(measureWeb && { measuredWebTimings: true }),
    ...(rust && (backend || auto || htmlOnly) && { backend: backend ?? 'default', workers, emptyPath }),
    ...(cancelled && { remoteCancellationObserved: true }), ...(timedOut && { remoteTimeoutObserved: true }) };
}

async function benchmarkHtml() {
  const trials = Number(repetitions);
  assert.ok(Number.isSafeInteger(trials) && trials > 0);
  const warmups = trials > 1 ? 2 : 0;
  const samples = [];
  for (let index = 0; index < warmups + trials; index++) {
    const cases = {};
    for (const engine of index % 2 ? ['rust', 'original'] : ['original', 'rust']) {
      await delay(125);
      cases[engine] = await check(engine, 'http-html', undefined, undefined, String(index));
    }
    assert.deepEqual(cases.rust.declarations, cases.original.declarations);
    assert.deepEqual(cases.rust.modelResults, cases.original.modelResults);
    assert.deepEqual(cases.rust.results, cases.original.results);
    assert.equal(cases.rust.workers, 0);
    assert.equal(cases.rust.requests, (tablesOnly ? tablePaths.length : 4) + 1);
    if (index >= warmups) samples.push(Object.fromEntries(Object.entries(cases).map(([engine, result]) => {
      const { elapsedMs, firstRequestMs, peakCommitBytes } = result;
      return [engine, { elapsedMs, firstRequestMs, peakCommitBytes }];
    })));
  }
  const summaries = Object.fromEntries(['original', 'rust'].map(engine => [engine,
    Object.fromEntries(Object.entries(samples[0][engine]).filter(([, value]) => Number.isFinite(value)).map(([name]) => {
      const values = samples.map(row => row[engine][name]).toSorted((a, b) => a - b);
      return [name, { p50: values[Math.ceil(trials * .5) - 1], p95: values[Math.ceil(trials * .95) - 1] }];
    }))]));
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    arch: arch(), windowsBuild: release(), processor: cpus()[0]?.model,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    trials, warmups, matchedDeclarationsModelAndPersistedResults: true, originalLogReadback: true,
    ...(tablesOnly && { pages: tablePaths }),
    fixedLoopbackServerAndModel: true, defaultRustNoNodeWorker: true, summaries, samples }, null, 2) + '\n');
}

async function interop() {
  const cases = [];
  for (const mode of timeoutOnly ? [] : htmlOnly ? ['http-html'] : native ? ['http-contract', 'http-text'] : option ? ['http-contract'] : ['direct', 'auxiliary', 'http-local', 'no-key']) {
    const original = await check('original', mode);
    const rust = await check('rust', mode, native ? nativeBackend : undefined);
    assert.deepEqual(rust.declarations, original.declarations);
    assert.deepEqual(rust.modelResults, original.modelResults);
    if (mode !== 'http-local') assert.deepEqual(rust.results, original.results);
    cases.push({ mode, original, rust });
  }
  for (const mode of timeoutOnly || htmlOnly ? [] : option ? ['http-cancel'] : ['no-grant', 'narrow', 'cancel']) {
    cases.push(await check('rust', mode, native ? nativeBackend : undefined));
  }
  let sameSession;
  if (timeoutOnly) {
    const dshResult = await check('rust', 'http-timeout', 'dsh');
    const rustResult = await check('rust', 'http-timeout', 'rust');
    assert.deepEqual(rustResult.modelResults, dshResult.modelResults);
    assert.deepEqual(rustResult.results, dshResult.results);
    cases.push(dshResult, rustResult);
  }
  if (native && !htmlOnly) {
    const handoff = { root: join(parent, 'backend-handoff'), calls: [], events: [] };
    const stages = [];
    for (const backend of auto ? ['auto', 'dsh', undefined] : ['rust', 'dsh', 'rust']) {
      stages.push(await check('rust', 'http-text', backend, handoff));
    }
    assert.deepEqual(stages.map(stage => stage.workers), [0, 1, 0]);
    assert.equal(handoff.calls.length, 6);
    sameSession = { preservedEventPrefix: true, previousToolResultsInModelRequests: true,
      stages: stages.map(({ backend, workers, requests, wire }) => ({ backend, workers, requests, wire })) };
  }
  if (complexTablesOnly) {
    const handoff = { root: join(parent, 'html-backend-handoff'), calls: [], events: [] };
    const stages = [];
    for (const backend of [undefined, 'dsh', undefined]) stages.push(await check('rust', 'http-html', backend, handoff));
    assert.deepEqual(stages.map(stage => stage.workers), [0, 1, 0]);
    for (const stage of stages.slice(1)) {
      assert.deepEqual(stage.results.map(({ id, ...result }) => result),
        stages[0].results.map(({ id, ...result }) => result));
      assert.deepEqual(stage.wire, stages[0].wire);
    }
    sameSession = { preservedEventPrefix: true, previousToolResultsInModelRequests: true,
      stages: stages.map(({ backend, workers, requests, wire }) => ({ backend, workers, requests, wire })) };
  }
  let fallback;
  if (auto) {
    const original = await check('rust', 'http-custom', 'dsh');
    const automatic = await check('rust', 'http-custom');
    assert.deepEqual(automatic.declarations, original.declarations);
    assert.deepEqual(automatic.results, original.results);
    assert.deepEqual(automatic.wire, original.wire);
    await assert.rejects(() => check('rust', 'http-custom', 'rust'), error => {
      assert.match(error.stderr, /--web-fetch-backend rust requires the standard HTTP provider/);
      assert.equal(active.requests, 0);
      assert.deepEqual(active.wire, []);
      return true;
    });
    fallback = { customToolTimeout: true, strictRustRejectedBeforeAnyRequest: true, original, automatic };
  }
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    officialSocketGuard: '127.0.0.1 fixture port only', originalLogReadback: true, cases, sameSession, fallback }, null, 2) + '\n');
}

try {
  if (htmlBenchmark) await benchmarkHtml();
  else await interop();
} finally {
  server.closeAllConnections();
  server.close();
}
