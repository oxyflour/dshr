import { createInterface } from 'node:readline';
import { appendFileSync } from 'node:fs';
import { crc32, deflateSync } from 'node:zlib';

const tools = [{
  name: 'add',
  description: 'Add two integers in the Desktop MCP fixture.',
  inputSchema: {
    type: 'object',
    properties: { a: { type: 'integer' }, b: { type: 'integer' } },
    required: ['a', 'b'],
    additionalProperties: false,
  },
  outputSchema: {
    type: 'object',
    properties: { total: { type: 'integer' } },
    required: ['total'],
    additionalProperties: false,
  },
}, {
  name: 'image',
  description: 'Return a generated PNG with surrounding text.',
  inputSchema: {
    type: 'object', properties: { invalid: { type: 'boolean' } }, additionalProperties: false,
  },
}];

function pngChunk(name, data) {
  const type = Buffer.from(name);
  const chunk = Buffer.alloc(12 + data.length);
  chunk.writeUInt32BE(data.length);
  type.copy(chunk, 4);
  data.copy(chunk, 8);
  chunk.writeUInt32BE(crc32(chunk.subarray(4, -4)), chunk.length - 4);
  return chunk;
}

function fixtureImage() {
  const side = 512;
  const stride = side * 3 + 1;
  const pixels = Buffer.alloc(stride * side);
  let state = 0x492eb519;
  for (let y = 0; y < side; y++) {
    for (let x = 1; x < stride; x++) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      pixels[y * stride + x] = state & 255;
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(side);
  header.writeUInt32BE(side, 4);
  header[8] = 8;
  header[9] = 2;
  return Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'), pngChunk('IHDR', header),
    pngChunk('IDAT', deflateSync(pixels)), pngChunk('IEND', Buffer.alloc(0)),
  ]).toString('base64');
}

const trace = process.argv[2];
const lifecycle = process.argv[3];
if (lifecycle) appendFileSync(lifecycle, 'spawn ' + process.pid + '\n');
let waiting;
for await (const line of createInterface({ input: process.stdin })) {
  const request = JSON.parse(line);
  if (lifecycle && ['server/discover', 'initialize', 'tools/call'].includes(request.method)) {
    appendFileSync(lifecycle, request.method + ' ' + process.pid + '\n');
  }
  if (trace && request.method === 'notifications/cancelled' && request.params.requestId === waiting) {
    appendFileSync(trace, 'cancelled\n');
    waiting = undefined;
  }
  if (request.id === undefined) continue;
  let result;
  if (request.method === 'initialize') {
    result = {
      protocolVersion: request.params.protocolVersion,
      capabilities: { tools: {}, resources: {} },
      serverInfo: { name: 'desktop-addition-fixture', version: '1.0.0' },
      instructions: 'Use the fixture tool for addition.',
    };
  } else if (request.method === 'tools/list') {
    result = { tools };
  } else if (request.method === 'resources/list') {
    result = request.params?.cursor === 'fixture-next'
      ? { resources: [{ uri: 'fixture://detail', name: 'Details' }] }
      : { resources: [{ uri: 'fixture://summary', name: 'Summary' }], nextCursor: 'fixture-next' };
  } else if (request.method === 'resources/templates/list') {
    result = { resourceTemplates: [{ uriTemplate: 'fixture://{section}', name: 'Fixture section' }] };
  } else if (request.method === 'resources/read' && request.params.uri === 'fixture://detail') {
    result = { contents: [{ uri: 'fixture://detail', mimeType: 'text/plain', text: 'Fixture resource details.' }] };
  } else if (request.method === 'tools/call' && request.params.name === 'image') {
    const good = { type: 'image', mimeType: 'image/png', data: fixtureImage() };
    result = { content: [
      { type: 'text', text: 'Before the MCP image.' },
      good,
      ...(request.params.arguments?.invalid ? [{ type: 'image', mimeType: 'image/svg+xml', data: 'AAAA' }] : []),
      { type: 'text', text: 'After the MCP image.' },
    ] };
  } else if (request.method === 'tools/call' && request.params.name === 'add') {
    const { a, b } = request.params.arguments;
    if (trace && a === 1000) {
      waiting = request.id;
      appendFileSync(trace, 'started\n');
      continue;
    }
    result = a < 0
      ? { isError: true, content: [{ type: 'text', text: 'Fixture rejects negative inputs.' }] }
      : { content: [{ type: 'text', text: `Fixture sum: ${a + b}` }], structuredContent: { total: a + b } };
  }
  const reply = { jsonrpc: '2.0', id: request.id };
  if (result) reply.result = result;
  else reply.error = { code: -32601, message: 'Unknown fixture method' };
  process.stdout.write(JSON.stringify(reply) + '\n');
}
