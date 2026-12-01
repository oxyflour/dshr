import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { release } from 'node:os';
import { resolve } from 'node:path';
import { exec } from './windows-shell-fixture.mjs';

const [binaryArg, report, count = '21'] = process.argv.slice(2);
assert.ok(binaryArg && report);
const binary = resolve(binaryArg);
const trials = Number(count);
assert.ok(Number.isSafeInteger(trials) && trials > 0);
const tool = { name: 'echo', description: 'Local test tool',
  inputSchema: { type: 'object', properties: { text: { type: 'string' } }, required: ['text'] } };
const serverInfo = { name: 'dshr-fixture', version: '1' };
const capabilities = { tools: {} };
const text = 'probe Unicode 测试';
const eras = ['legacy', 'modern', 'stateful', 'cancel'];
const context = { active: undefined };

const server = createServer(async (request, response) => {
  const active = context.active;
  try {
    assert.equal(request.url, '/' + active.era);
    if (request.method === 'GET') return response.writeHead(405).end();
    if (request.method === 'DELETE') {
      assert.equal(request.headers['mcp-session-id'], 'fixture-session');
      active.methods.push('DELETE');
      return response.writeHead(200).end();
    }
    assert.equal(request.method, 'POST');
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const { id, method, params, jsonrpc } = JSON.parse(Buffer.concat(chunks));
    assert.equal(jsonrpc, '2.0');
    active.methods.push(method);
    const stateful = ['stateful', 'cancel'].includes(active.era);
    if (stateful && !['server/discover', 'initialize'].includes(method)) {
      assert.equal(request.headers['mcp-session-id'], 'fixture-session');
    }
    if (id === undefined) {
      if (method === 'notifications/cancelled') {
        assert.equal(active.era, 'cancel');
        assert.equal(params.requestId, active.pending);
        assert.equal(params.reason, 'fixture cancelled');
      }
      return response.writeHead(202).end();
    }
    let status = 200;
    let error;
    let result;
    const modern = active.era === 'modern';
    if (modern) {
      assert.equal(request.headers['mcp-protocol-version'], '2026-07-28');
      assert.equal(params?._meta?.['io.modelcontextprotocol/protocolVersion'], '2026-07-28');
    }
    switch (method) {
      case 'server/discover':
        if (modern) {
          result = { resultType: 'complete', supportedVersions: ['2026-07-28'], capabilities,
            ttlMs: 0, cacheScope: 'public', _meta: { 'io.modelcontextprotocol/serverInfo': serverInfo } };
        } else {
          status = 400;
          error = { code: -32601, message: 'This fixture uses initialize' };
        }
        break;
      case 'initialize':
        assert.equal(modern, false);
        result = { protocolVersion: '2025-11-25', capabilities, serverInfo };
        if (stateful) response.setHeader('Mcp-Session-Id', 'fixture-session');
        break;
      case 'tools/list':
        result = { tools: [tool], ...(modern && { resultType: 'complete', ttlMs: 0, cacheScope: 'public' }) };
        break;
      case 'tools/call':
        assert.equal(params.name, tool.name);
        assert.equal(params.arguments.text, text);
        if (active.era === 'cancel') {
          active.pending = id;
          return;
        }
        result = { content: [{ type: 'text', text }], ...(modern && { resultType: 'complete' }) };
        break;
      default:
        assert.fail('Unexpected fixture method ' + method);
    }
    const payload = JSON.stringify({ jsonrpc: '2.0', id, ...(error ? { error } : { result }) });
    if (stateful && ['tools/list', 'tools/call'].includes(method)) {
      return response.writeHead(status, { 'Content-Type': 'text/event-stream' }).end('data: ' + payload + '\n\n');
    }
    response.writeHead(status, { 'Content-Type': 'application/json' }).end(payload);
  } catch (error) {
    active.error = error;
    response.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const base = 'http://127.0.0.1:' + server.address().port;
const samples = {};
try {
  for (let i = 0; i < trials + 2; i++) {
    for (const era of i % 2 ? [...eras].reverse() : eras) {
      const active = { era, methods: [] };
      context.active = active;
      const started = performance.now();
      const cancel = era === 'cancel';
      const { stdout } = await exec(binary, [base + '/' + era, ...(cancel ? ['--cancel'] : [])], { timeout: 15000 }).catch(error => {
        throw active.error ?? error;
      });
      const elapsedMs = performance.now() - started;
      if (active.error) throw active.error;
      const { tools, result, cancelRequested, ...timings } = JSON.parse(stdout);
      assert.deepEqual(tools, [tool]);
      assert.equal(cancelRequested, cancel);
      if (cancel) assert.equal(result, null);
      else {
        assert.deepEqual(result.content, [{ type: 'text', text }]);
        assert.notEqual(result.isError, true);
      }
      const expected = era === 'modern' ? ['server/discover', 'tools/list', 'tools/call']
        : ['server/discover', 'initialize', 'notifications/initialized', 'tools/list', 'tools/call'];
      if (cancel) expected.push('notifications/cancelled');
      if (['stateful', 'cancel'].includes(era)) expected.push('DELETE');
      assert.deepEqual(active.methods, expected);
      if (i >= 2) (samples[era] ??= []).push({ elapsedMs, ...timings, methods: active.methods });
    }
  }
} finally {
  server.closeAllConnections();
  server.close();
}
const quantiles = (rows, key) => {
  const sorted = rows.map(row => row[key]).toSorted((a, b) => a - b);
  return { p50: sorted[Math.ceil(sorted.length * .50) - 1], p95: sorted[Math.ceil(sorted.length * .95) - 1] };
};
const summary = Object.fromEntries(eras.map(era => [era, Object.fromEntries(
  ['elapsedMs', 'connectMs', 'discoverMs', 'callMs', 'closeMs'].map(key => [key, quantiles(samples[era], key)]),
)]));
await writeFile(report, JSON.stringify({
  rmcp: '3.12.0', windowsBuild: release(), executableSha256: createHash('sha256').update(await readFile(binary)).digest('hex'),
  trials, warmups: 2, localFixtureOnly: true, summary, samples,
}, null, 2) + '\n');
