import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';

assert.ok(process.argv[2], 'pass the locked Windows Desktop executable');
const desktop = resolve(process.argv[2]);
const archiveRoot = join(dirname(desktop), 'resources', 'app.asar', 'dsh');
await mkdir(resolve('target'), { recursive: true });
const work = await mkdtemp(join(resolve('target'), 'm1-model-mux-'));
await mkdir(join(work, 'profiles', 'desktop'), { recursive: true });
const fragments = Array.from({ length: 80 }, (_, index) => `p${index}|`);
// Leave the locked provider real. Replace only the external HTTP response.
const fixture = String.raw`
import assertFixture from 'node:assert/strict';
globalThis.fetch = async (input, init) => {
  const request = new Request(input, init);
  assertFixture.equal(new URL(request.url).pathname, '/v1/chat/completions');
  assertFixture.equal(request.headers.get('authorization'), 'Bearer ipc-fixture');
  const body = await request.json();
  assertFixture.equal(body.model, 'fixture-model');
  assertFixture.match(JSON.stringify(body.messages), /batch probe/);
  const fragments = FRAGMENTS;
  const event = (delta, finish_reason) => 'data: ' + JSON.stringify({
    id: 'fixture', object: 'chat.completion.chunk', created: 0, model: 'fixture-model',
    choices: [{ index: 0, delta, finish_reason }],
  }) + '\n\n';
  const encoder = new TextEncoder();
  return new Response(new ReadableStream({
    start(controller) {
      controller.enqueue(encoder.encode(event({ role: 'assistant', content: fragments[0] }, null)));
      setTimeout(() => {
        const tail = fragments.slice(1).map(content => event({ content }, null)).join('');
        controller.enqueue(encoder.encode(tail + event({}, 'stop') + 'data: [DONE]\n\n'));
        controller.close();
      }, 35);
    },
  }), { headers: { 'Content-Type': 'text/event-stream' } });
};
`.replace('FRAGMENTS', JSON.stringify(fragments));
const parts = await Promise.all(
  ['model-stream.mjs', 'call-frame.mjs', 'model.mjs', 'executor-protocol.mjs', 'executor-mux.mjs'].map(file =>
    readFile(new URL('../../crates/plugin-host/src/' + file, import.meta.url), 'utf8')),
);
const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  /^(path|systemroot|windir|temp|tmp|home|userprofile|localappdata)$/i.test(name)));
const child = spawn(desktop, ['--expose-internals', '--input-type=module', '-e',
  [fixture, ...parts].join('\n'), '--', archiveRoot], {
  windowsHide: true, timeout: 10_000,
  env: { ...environment, ELECTRON_RUN_AS_NODE: '1', DSH_HOME: work,
    DSHR_IPC_MUX: '1', DSHR_MODEL_CREDENTIAL: 'ipc-fixture' },
  stdio: ['pipe', 'pipe', 'inherit'],
});
const stopped = once(child, 'close');
const input = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
const send = packet => child.stdin.write(JSON.stringify({ protocol: 2, ...packet }) + '\n');
async function read(id) {
  const line = await input.next();
  assert.equal(line.done, false);
  const packet = JSON.parse(line.value);
  assert.equal(packet.protocol, 2);
  assert.equal(packet.id, id);
  if (packet.callback === undefined) assert.equal(packet.ok, true, JSON.stringify(packet));
  return packet;
}
let receipts = 0;
let text = '';
try {
  send({ id: 1, operation: 'hello', args: {
    provider: 'ipc-fixture', model: 'fixture-model', credentials: null, account: null, desktop: true, baseUrl: null,
    profile: { displayName: 'IPC Fixture', api: 'openai-completions', apiKeyEnv: 'IPC_FIXTURE_KEY',
      baseURL: 'http://127.0.0.1:9/v1', models: [{ id: 'fixture-model', contextWindow: 4096, maxTokens: 64 }] },
  } });
  assert.equal((await read(1)).result.dsh, '0.2.2-rc.5');
  send({ id: 2, operation: 'model/stream', args: { sessionId: 'ipc-fixture', tools: [],
    messages: [{ role: 'user', content: [{ type: 'text', text: 'batch probe' }], source: { kind: 'user' } }],
  } });
  for (;;) {
    const packet = await read(2);
    if (packet.callback === undefined) {
      assert.equal(packet.result.finish, 'stop');
      break;
    }
    assert.equal(packet.operation, 'model/deltas');
    assert.deepEqual(packet.args.map(delta => delta.type), packet.args.map(() => 'text-delta'));
    text += packet.args.map(delta => delta.text).join('');
    if (++receipts === 1) {
      assert.equal(text, fragments[0]);
      // The stream is explicitly waiting for this callback's receipt.
      send({ id: 3, operation: 'model/catalog', args: null });
      const catalog = (await read(3)).result;
      assert.ok(catalog.some(group => group.id === 'ipc-fixture'));
    }
    send({ id: 2, callback: packet.callback, ok: true, result: null });
  }
  assert.equal(text, fragments.join(''));
  assert.ok(receipts < fragments.length);
} finally {
  child.stdin.end();
  assert.deepEqual(await stopped, [0, null]);
}
console.log(JSON.stringify({ provider: 'locked pi-ai', transport: 'protocol 2', inMemorySse: true,
  catalogWhileWaitingForStreamReceipt: true, sourceDeltas: fragments.length, receipts, textInOrder: true,
}));
