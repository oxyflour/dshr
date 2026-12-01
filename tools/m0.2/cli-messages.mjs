import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { completedTextHistory, withDshHistory, writeHistory } from '../m0.5/session-history-fixture.mjs';

const [installation, executable, report] = process.argv.slice(2);
assert.ok(installation && executable, 'pass the locked DSH installation and dshr.exe');
const require = createRequire(resolve(installation, 'package.json'));
const upstreamVersion = require('@deepseek-ai/dsh/package.json').version;
assert.equal(upstreamVersion, '0.2.2-rc.5');
const large = process.env.DSHR_TEST_LARGE_MESSAGES === '1';
const largeRequestBytes = 1024 * 1024;
const seedTurns = large ? 256 : 0;
const seedEvents = completedTextHistory(seedTurns);
for (const event of seedEvents.filter(event => event.type === 'assistant/message')) {
  event.data.message.content[0].text = event.data.message.content[0].text.repeat(4);
}
const root = await mkdtemp(join(tmpdir(), 'dshr-messages-'));
const workspace = join(root, '工作区');
await mkdir(workspace);
const storage = join(root, 'sessions');
const key = 'synthetic-deepseek-credential';
const requests = [];
const requestSizes = [];
const failures = [];
let redirectFollowed = false;
let cancelledSocket = false;
const earlyResponses = [];

const frame = (record) => `event: ${record.type}\r\ndata: ${JSON.stringify(record)}\r\n\r\n`;
const start = { type: 'message_start', message: { usage: { input_tokens: 5, output_tokens: 0 } } };
const textStart = { type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } };
const delta = (text) => ({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } });
const stop = (index) => ({ type: 'content_block_stop', index });
const toolStart = { type: 'content_block_start', index: 1,
  content_block: { type: 'tool_use', id: 'tool_fixture', name: 'count_chars', input: {} } };
const input = (part) => ({ type: 'content_block_delta', index: 1,
  delta: { type: 'input_json_delta', partial_json: part } });
const finish = (reason) => [
  { type: 'message_delta', delta: { stop_reason: reason }, usage: { output_tokens: 4, cache_read_input_tokens: 2 } },
  { type: 'message_stop' },
];

const server = createServer(async (request, reply) => {
  try {
    if (request.url === '/redirect-target') {
      redirectFollowed = true;
      reply.writeHead(400).end();
      return;
    }
    assert.equal(request.method, 'POST');
    assert.equal(request.headers['x-api-key'], key);
    assert.equal(request.headers.accept, 'text/event-stream');
    if (request.url === '/early-auth/v1/messages' || request.url === '/early-redirect/v1/messages') {
      assert.ok(Number(request.headers['content-length']) >= largeRequestBytes);
      const status = request.url.startsWith('/early-auth/') ? 401 : 307;
      earlyResponses.push(status);
      if (status === 307) reply.setHeader('Location', '/redirect-target');
      reply.writeHead(status).end();
      request.resume();
      return;
    }
    assert.equal(request.url, '/anthropic/v1/messages');
    let raw = '';
    request.setEncoding('utf8');
    for await (const chunk of request) raw += chunk;
    requestSizes.push(Buffer.byteLength(raw));
    const body = JSON.parse(raw);
    requests.push(body);
    assert.equal(body.model, 'deepseek-flash');
    assert.equal(body.stream, true);
    assert.deepEqual(body.thinking, { type: 'disabled' });
    assert.equal(body.tools[0].input_schema.properties.text.type, 'string');
    const last = body.messages.at(-1);
    const text = last.content.at(-1).text;
    if (text === 'auth') {
      reply.writeHead(401).end(key);
      return;
    }
    if (text === 'redirect') {
      reply.writeHead(307, { Location: '/redirect-target' }).end();
      return;
    }
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' });
    if (text === 'cancel') {
      reply.on('close', () => { cancelledSocket = true; });
      reply.write([start, textStart, delta('可见前缀')].map(frame).join(''));
      return;
    }
    if (text === 'truncated') {
      reply.end([start, textStart, delta('未完整')].map(frame).join(''));
      return;
    }
    let records;
    if (text === 'run tool') {
      records = [start, textStart, delta('正在计数'), stop(0), toolStart, input('{"text":"'), input('汉😀x"}'), stop(1), ...finish('tool_use')];
    } else if (text === 'max') {
      records = [start, textStart, delta('截断'), stop(0), toolStart, input('{"unknown"'), stop(1), ...finish('max_tokens')];
    } else {
      if (text !== 'resume') {
        assert.equal(last.content[0].type, 'tool_result');
        assert.equal(last.content[0].tool_use_id, 'tool_fixture');
        assert.equal(last.content[0].content[0].text, '3');
        assert.equal(last.content[0].is_error, false);
      }
      records = [start, textStart, delta(text === 'resume' ? '续跑成功' : '结果是 3'), stop(0), ...finish('end_turn')];
    }
    const bytes = Buffer.from(records.map(frame).join(''));
    const split = bytes.findIndex((byte) => byte >= 0xe0);
    assert.ok(split >= 0);
    reply.write(bytes.subarray(0, split + 1));
    setTimeout(() => { reply.end(bytes.subarray(split + 1)); }, 8);
  } catch (error) {
    failures.push(String(error));
    if (!reply.headersSent) reply.writeHead(400);
    reply.end('fixture error');
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

async function processCli(args, route = 'anthropic') {
  const child = spawn(resolve(executable), args, { stdio: ['ignore', 'pipe', 'pipe'], timeout: 15000,
    env: { ...process.env, DEEPSEEK_API_KEY: key,
      DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}/${route}/` } });
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8').on('data', (part) => { stdout += part; });
  child.stderr.setEncoding('utf8').on('data', (part) => { stderr += part; });
  const [exit, signal] = await once(child, 'close');
  assert.notEqual(exit, null, `${signal}\n${stderr}`);
  assert.ok(!stdout.includes(key) && !stderr.includes(key), 'credential escaped the transport');
  return { exit, stderr, rows: stdout.trim().split('\n').filter(Boolean).map(JSON.parse) };
}

const common = ['--data-dir', storage, '--workspace', workspace];
const seeded = new Set();
async function run(id, prompt, extra = [], route) {
  if (large && !seeded.has(id)) {
    await withDshHistory(installation, storage, 'zstd', store => writeHistory(store, id, workspace, seedEvents));
    seeded.add(id);
  }
  return processCli(['run', ...common, '--session', id, '--allow-tool', 'count_chars', '--json', ...extra, '--', prompt], route);
}
const history = async (id) => (await processCli(['history', ...common, '--session', id])).rows[0];

try {
  const first = await run('试用', 'run tool');
  assert.equal(first.exit, 0, first.stderr);
  assert.deepEqual(first.rows.filter(({ type }) => type === 'text').map(({ text }) => text), ['正在计数', '结果是 3']);
  assert.equal(requests.length, 2);
  const followup = requests[1].messages.slice(seedTurns * 2);
  assert.deepEqual(followup.map(({ role }) => role), ['user', 'assistant', 'user']);
  assert.equal(followup[1].content[1].input.text, '汉😀x');
  const second = await run('试用', 'resume');
  assert.equal(second.exit, 0, second.stderr);
  assert.equal(requests.length, 3);
  assert.equal(requests[2].messages.at(-1).content[0].text, 'resume');
  assert.equal(requests[2].messages.at(-2).content[0].text, '结果是 3');
  const prior = await history('试用');
  const assistant = prior.events.filter(({ type }) => type === 'assistant/message');
  assert.equal(assistant.length, seedTurns + 3);
  assert.equal(assistant[seedTurns].data.message.source.provider, 'deepseek-official');
  assert.deepEqual(assistant[seedTurns].data.usage, {
    inputTokens: 5, outputTokens: 4, cacheReadTokens: 2, totalTokens: 11,
  });
  await withDshHistory(installation, storage, 'zstd', async store => {
    const reader = await store.open('试用', 'read');
    try { assert.deepEqual((await reader.read()).events, prior.events); } finally { await reader.close(); }
  });

  const cancelled = await run('cancel', 'cancel', ['--cancel-after-ms', '1200']);
  assert.equal(cancelled.exit, 130, cancelled.stderr);
  assert.equal(cancelled.rows.find(({ type }) => type === 'text').text, '可见前缀');
  assert.ok(cancelled.rows.some(({ event }) => event?.data?.interrupted === true));
  for (let attempt = 0; !cancelledSocket && attempt < 30; attempt += 1) {
    await new Promise((done) => setTimeout(done, 10));
  }
  assert.ok(cancelledSocket, 'cancelled WinHTTP request left its response open');

  const max = await run('max', 'max');
  assert.equal(max.exit, 2, max.stderr);
  assert.ok(!max.rows.some(({ event }) => event?.type === 'tool/call'));
  assert.equal(max.rows.at(-1).event.data.reason.kind, 'max-tokens');

  const truncated = await run('truncated', 'truncated');
  assert.equal(truncated.exit, 1);
  assert.match(truncated.stderr, /closed before message_stop/);
  assert.equal(truncated.rows.at(-1).event.data.reason.kind, 'error');

  const auth = await run('auth', 'auth');
  assert.equal(auth.exit, 1);
  assert.match(auth.stderr, /HTTP 401/);
  const redirect = await run('redirect', 'redirect');
  assert.equal(redirect.exit, 1);
  assert.match(redirect.stderr, /HTTP 307/);
  if (large) {
    for (const [route, status] of [['early-auth', 401], ['early-redirect', 307]]) {
      const early = await run(route, route, [], route);
      assert.equal(early.exit, 1, early.stderr);
      assert.match(early.stderr, new RegExp('HTTP ' + status));
    }
    assert.deepEqual(earlyResponses, [401, 307]);
  }
  assert.equal(redirectFollowed, false);
  assert.deepEqual(failures, []);
  if (large) assert.ok(requestSizes.every(bytes => bytes >= largeRequestBytes), requestSizes.join(', '));
} finally {
  server.closeAllConnections();
  await new Promise((done) => server.close(done));
}

const proof = JSON.stringify({ upstreamVersion, transport: 'WinHTTP loopback with synthetic credential',
  cliSha256: createHash('sha256').update(await readFile(resolve(executable))).digest('hex'),
  seededTurns: seedTurns, requestBytes: { min: Math.min(...requestSizes), max: Math.max(...requestSizes) },
  ...(large && { earlyResponses }),
  requestsVerified: requests.length, nativeToolRoundTrip: true, resumedHistorySent: true,
  originalDshReadsNativeUsageAndEvents: true, cancelledStreamClosed: true,
  truncatedStreamFailsTurn: true, maxTokensDoesNotDispatchPartialTool: true,
  http401HidesCredential: true, redirectsNotFollowed: true,
}, null, 2) + '\n';
if (report) await writeFile(resolve(report), proof);
process.stdout.write(proof);
