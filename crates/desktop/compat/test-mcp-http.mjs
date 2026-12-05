import { createServer } from 'node:http';
import { appendFileSync } from 'node:fs';
import { once } from 'node:events';

const trace = process.argv[2];
const streamResults = process.argv[3] === '--stream-results';
const sessions = new Map();
const credentials = streamResults
  ? new Map([['Bearer dshr-mcp-stream-fixture-first', 'first'], ['Bearer dshr-mcp-stream-fixture-next', 'next']])
  : new Map([['Bearer dshr-mcp-http-fixture', 'literal']]);
const record = (entry) => appendFileSync(trace, JSON.stringify(entry) + '\n');
let next = 0;
const tools = [{
  name: 'add',
  description: 'Add two integers on the HTTP fixture.',
  inputSchema: {
    type: 'object', properties: { a: { type: 'integer' }, b: { type: 'integer' } },
    required: ['a', 'b'], additionalProperties: false,
  },
}];

const server = createServer(async (request, response) => {
  const credential = credentials.get(request.headers.authorization);
  if (!credential) {
    if (streamResults) record({ event: 'unauthorized' });
    response.writeHead(401).end();
    return;
  }
  const session = request.headers['mcp-session-id'];
  const belongsToCredential = sessions.get(session) === credential;
  if (request.method === 'DELETE') {
    if (belongsToCredential) sessions.delete(session);
    response.writeHead(belongsToCredential ? 204 : 404).end();
    return;
  }
  if (streamResults && request.method === 'GET') {
    if (!belongsToCredential) {
      response.writeHead(404).end();
      return;
    }
    record({ event: 'stream-open', session, credential });
    response.once('close', () => record({ event: 'stream-close', session, credential }));
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    response.write(': fixture server stream\n\n');
    return;
  }
  if (request.method !== 'POST') {
    response.writeHead(405, { Allow: 'POST, DELETE' }).end();
    return;
  }
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const message = JSON.parse(Buffer.concat(chunks));
  const reply = { jsonrpc: '2.0', id: message.id };
  if (message.method === 'initialize') {
    const id = 'mcp-fixture-' + (++next);
    sessions.set(id, credential);
    if (streamResults) record({ event: 'initialize', session: id, credential });
    response.setHeader('Mcp-Session-Id', id);
    reply.result = { protocolVersion: message.params.protocolVersion, capabilities: { tools: {} },
      serverInfo: { name: 'desktop-http-fixture', version: '1.0.0' } };
  } else if (message.method === 'server/discover') {
    reply.error = { code: -32601, message: 'Fixture uses legacy MCP negotiation' };
  } else if (!belongsToCredential) {
    response.writeHead(404).end();
    return;
  } else if (message.id === undefined) {
    response.writeHead(202).end();
    return;
  } else if (message.method === 'tools/list') {
    reply.result = { tools };
  } else if (message.method === 'tools/call' && message.params.name === 'add') {
    const { a, b } = message.params.arguments;
    if (streamResults) {
      if (!request.headers.accept?.split(',').some(type => type.trim() === 'text/event-stream')) {
        response.writeHead(406).end();
        return;
      }
      record({ event: 'call', session, credential, a, b });
      reply.result = { content: [{ type: 'text', text: `HTTP event stream sum: ${a + b}` }] };
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      response.write(': fixture keepalive\n\n');
      response.end(`event: message\ndata: ${JSON.stringify(reply)}\n\n`);
      return;
    }
    record({ session, a, b });
    reply.result = { content: [{ type: 'text', text: `HTTP fixture sum: ${a + b}` }] };
  } else {
    reply.error = { code: -32601, message: 'Unknown fixture method' };
  }
  response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(reply));
});

server.listen(0, '127.0.0.1');
await once(server, 'listening');
process.stdout.write(`http://127.0.0.1:${server.address().port}/mcp\n`);
process.stdin.resume();
await once(process.stdin, 'end');
server.close();
server.closeAllConnections();
