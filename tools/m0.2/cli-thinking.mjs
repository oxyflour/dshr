import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg, 'pass the locked DSH install and candidate CLI');
const installation = resolve(installArg);
const cli = resolve(cliArg);
const require = createRequire(join(installation, 'package.json'));
const version = '0.2.2-rc.5';
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const parent = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(parent, { recursive: true });
const root = mkdtempSync(join(parent, 'dshr-thinking-'));
const cwd = join(root, 'workspace');
mkdirSync(cwd);
const key = 'thinking-synthetic-credential';
const id = 'thinking';
const source = join(root, 'native');
const copy = join(root, 'copy');
const home = join(root, 'headless-home');
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const starts = { type: 'message_start', message: { usage: { input_tokens: 12, output_tokens: 0 } } };
const begin = (index, content_block) => ({ type: 'content_block_start', index, content_block });
const delta = (index, data) => ({ type: 'content_block_delta', index, delta: data });
const close = index => ({ type: 'content_block_stop', index });
const finish = stop_reason => [
  { type: 'message_delta', delta: { stop_reason }, usage: { output_tokens: 5 } }, { type: 'message_stop' },
];
const frames = data => data.map(record => `event: ${record.type}\ndata: ${JSON.stringify(record)}\n\n`).join('');
const thoughts = (index, text, signature = '') => [
  begin(index, { type: 'thinking', thinking: '', ...(signature && { signature: signature.slice(0, 3) }) }),
  delta(index, { type: 'thinking_delta', thinking: text.slice(0, 10) }),
  delta(index, { type: 'thinking_delta', thinking: text.slice(10) }),
  ...(signature ? [delta(index, { type: 'signature_delta', signature: signature.slice(3) })] : []), close(index),
];
const output = (index, text) => [begin(index, { type: 'text', text: '' }), delta(index, { type: 'text_delta', text }), close(index)];
const todoId = 'tool_fixture_thinking';
const todo = [begin(3, { type: 'tool_use', id: todoId, name: 'todo_write', input: {} }),
  delta(3, { type: 'input_json_delta', partial_json: '{"todos":[{"content":"Check replay","status":"completed"}]}' }), close(3)];
const requests = [];
const errors = [];
let closedOnCancel = false;
let handler;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], key);
    request.setEncoding('utf8');
    let raw = '';
    for await (const part of request) raw += part;
    const body = JSON.parse(raw);
    requests.push(body);
    const records = handler(body);
    reply.writeHead(200, { 'Content-Type': 'text/event-stream' });
    if (records === null) {
      reply.on('close', () => { closedOnCancel = true; });
      reply.write(frames([starts, begin(0, { type: 'thinking', thinking: 'Interrupted fixture.' })]));
    } else {
      // Split a multibyte token when present, including inside a thinking delta.
      const bytes = Buffer.from(frames([starts, ...records]));
      const split = bytes.findIndex(byte => byte >= 0xe0) + 1;
      reply.write(bytes.subarray(0, split));
      reply.end(bytes.subarray(split));
    }
  } catch (error) {
    errors.push(String(error));
    if (!reply.headersSent) reply.writeHead(400);
    reply.end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const provider = { ...env, DEEPSEEK_API_KEY: key, DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}`,
  DSH_HOME: home, DSH_TELEMETRY_MODE: 'DISABLED' };
function run(args) {
  const result = spawnSync(cli, args, { cwd, encoding: 'utf8', timeout: 30000 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  return JSON.parse(result.stdout);
}
async function execute(exe, args, respond, expected = 0) {
  handler = respond;
  const count = requests.length;
  const child = spawn(exe, args, { cwd, env: provider, timeout: 45000, stdio: ['ignore', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  const [status, signal] = await once(child, 'close');
  assert.equal(status, expected, `${signal}\n${stderr}\n${errors.join('\n')}`);
  assert.ok(!stderr.includes(key) && !stdout.includes(key));
  return { stdout, stderr, count: requests.length - count };
}
const options = data => ['--data-dir', data, '--session', id];
const runRust = (data, prompt, flags, respond, status) => execute(cli, ['run', ...options(data),
  '--workspace', cwd, '--allow-tool', 'todo_write', ...flags, '--json', '--', prompt], respond, status);
const visible = result => result.stdout.trim().split('\n').filter(Boolean).map(JSON.parse)
  .filter(row => row.type === 'text').map(row => row.text).join('');
const thinking = (body, effort, model = 'deepseek-flash') => {
  assert.equal(body.model, model);
  assert.deepEqual(body.thinking, { type: 'enabled' });
  assert.deepEqual(body.output_config, { effort });
  return body.messages.flatMap(message => message.content).filter(block => block.type === 'thinking');
};
const a = { type: 'thinking', thinking: 'Synthetic 初始 reasoning.', signature: 'sig-A' };
const b = { type: 'thinking', thinking: 'Synthetic second step.', signature: 'sig-B' };
const c = { type: 'thinking', thinking: 'Synthetic original step.', signature: 'sig-C' };
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const history = (data, original = false) => run(['history', ...options(data), ...(original ? ['--dsh-install', installation, '--persistence', 'dsh'] : [])]);

try {
  const first = await runRust(source, 'Persist thinking for interop.', ['--reasoning-effort', 'low'], body => {
    const prior = thinking(body, 'low');
    if (prior.length === 0) return [...thoughts(7, a.thinking, a.signature), ...todo, ...output(9, 'Using tool. '), ...finish('tool_use')];
    assert.deepEqual(prior, [a]);
    assert.deepEqual(body.messages.at(-2).content.map(block => block.type), ['thinking', 'tool_use', 'text']);
    assert.equal(body.messages.at(-1).content[0].tool_use_id, todoId);
    assert.equal(body.messages.at(-1).content[0].is_error, false);
    return [...thoughts(0, b.thinking, b.signature), ...output(1, 'First turn.'), ...finish('end_turn')];
  });
  assert.equal(first.count, 2);
  assert.equal(visible(first), 'Using tool. First turn.');
  const native = history(source);
  assert.deepEqual(history(source, true), native);
  const assistant = native.events.filter(event => event.type === 'assistant/message');
  assert.deepEqual(assistant[0].data.message.content.map(block => block.type), ['reasoning', 'tool-call', 'text']);
  const replay = assistant[0].data.message.source.replayState;
  assert.deepEqual(replay.blocks, [{ type: 'reasoning', signature: a.signature }, { type: 'tool-call' }, { type: 'text' }]);
  assert.deepEqual(assistant[0].data.stream.at(-1).chunk.replayState, replay);
  const packed = assistant[0].data.stream.filter(row => row.type === 'reasoning-chunks');
  assert.equal(packed.length, 1);
  assert.equal(packed[0].texts.length, 2);
  assert.equal(packed[0].dt.length, 1);
  const sourcePath = run(['stat', ...options(source)]).location.path;
  const sourceHash = sha(sourcePath);
  assert.equal(run(['export-headless', ...options(source), '--output-data-dir', copy]).systemHeadAdded, false);
  const patch = join(root, 'original.patch.yml');
  writeFileSync(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: copy, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { thinking: 'enabled', reasoningEffort: 'low' } },
  ]));
  const official = await execute(process.execPath, [resolve(installation, 'node_modules/@deepseek-ai/dsh/lib/bin.js'),
    '--profile', 'headless', '--patch', patch, '--session-id', id, 'Continue with the original runner.'], body => {
    assert.deepEqual(thinking(body, 'low'), [a, b]);
    return [...thoughts(0, c.thinking, c.signature), ...output(1, 'Original turn.'), ...finish('end_turn')];
  });
  assert.equal(official.count, 1);
  assert.equal(official.stdout.trim(), 'Original turn.');
  const rust = await runRust(copy, 'Return to Rust.', ['--reasoning-effort', 'max'], body => {
    assert.deepEqual(thinking(body, 'max'), [a, b, c]);
    return [...output(0, 'Back in Rust.'), ...finish('end_turn')];
  });
  assert.equal(rust.count, 1);
  assert.equal(visible(rust), 'Back in Rust.');
  assert.deepEqual(history(copy, true), history(copy));
  assert.equal(sha(sourcePath), sourceHash);

  const other = await runRust(copy, 'Change model.', ['--reasoning-effort', 'high', '--model', 'deepseek-v4-pro'], body => {
    assert.deepEqual(thinking(body, 'high', 'deepseek-v4-pro'), [a, b, c].map(({ signature, ...text }) => text));
    return [...output(0, 'Model changed.'), ...finish('end_turn')];
  });
  assert.equal(visible(other), 'Model changed.');

  const cancelled = join(root, 'cancelled');
  const abort = await runRust(cancelled, 'Cancel before visible output.', ['--reasoning-effort', 'low', '--cancel-after-ms', '1200'], () => null, 130);
  assert.equal(visible(abort), '');
  const partial = history(cancelled).events.find(event => event.type === 'assistant/message');
  assert.equal(partial.data.interrupted, true);
  assert.deepEqual(partial.data.message.content, [{ type: 'reasoning', text: 'Interrupted fixture.' }]);
  assert.equal(partial.data.message.source.replayState, undefined);
  assert.equal(closedOnCancel, true);

  const limited = join(root, 'limited');
  await runRust(limited, 'Truncate before tool input.', ['--reasoning-effort', 'high'], () => [
    ...thoughts(0, 'Synthetic truncated step.', 'sig-max'),
    begin(1, { type: 'tool_use', id: 'truncated', name: 'todo_write', input: {} }),
    delta(1, { type: 'input_json_delta', partial_json: '{' }), close(1), ...finish('max_tokens'),
  ], 2);
  const limitLog = history(limited);
  assert.ok(!limitLog.events.some(event => event.type === 'tool/call'));
  assert.deepEqual(limitLog.events.find(event => event.type === 'assistant/message').data.message.source.replayState.blocks,
    [{ type: 'reasoning', signature: 'sig-max' }]);

  const profile = join(root, 'dshr-profile.json');
  const profileData = join(root, 'profile-data');
  writeFileSync(profile, JSON.stringify({ dataDir: profileData, dshInstall: installation, dshProfile: { name: 'headless', home } }));
  const implicit = await execute(cli, ['run', '--profile', profile, '--session', id, '--json', '--', 'Check default effort.'], body => {
    assert.deepEqual(thinking(body, 'high'), []);
    return [...output(0, 'Profile default.'), ...finish('end_turn')];
  });
  assert.equal(visible(implicit), 'Profile default.');
  assert.deepEqual(errors, []);
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
const result = JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, platform: process.platform,
  cliSha256: sha(cli), requestsVerified: requests.length, toolRoundTrip: true, rustToHeadlessToRust: true,
  preservedReasoningAndSignatureOnRestart: true, signatureOmittedForDifferentModel: true, cancelledThinkingRetained: true,
  incompleteToolNotDispatchedAtLimit: true, dshProfileDefaultEffort: 'high', standardOutputContainsOnlyVisibleText: true,
  reasoningFragmentsPackedTogether: true,
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), result);
process.stdout.write(result);
