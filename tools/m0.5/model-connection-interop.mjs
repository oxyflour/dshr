import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { chunks, messagesAnswer, prompt } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const pkg of ['dsh', 'dsh-llm-deepseek', 'dsh-llm-deepseek-api-key']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const root = await mkdtemp(join(tmpdir(), 'dshr-model-connection-'));
const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
let active;
const server = createServer(async (request, response) => {
  try {
    active.calls++;
    assert.equal(request.url, active.path);
    assert.ok(request.headers['x-api-key'] === active.key, 'unexpected fixture key');
    const body = [];
    for await (const chunk of request) body.push(chunk);
    const input = JSON.parse(Buffer.concat(body));
    assert.equal(input.model, 'deepseek-flash');
    const expectedText = active.title ? 'Generate the session title from this JSON array' : prompt;
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(messagesAnswer(input, 'text', undefined, false, expectedText));
  } catch (error) {
    active.failure = error;
    response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const url = 'http://127.0.0.1:' + server.address().port;
const ref = 'DSHR_FIXTURE_ROUTE_KEY';
const routeKey = 'synthetic-named-route-key';
const ambientKey = 'synthetic-ambient-key';

async function check(engine, name, config, namedKey, expectedPath, expectedKey) {
  const dir = join(root, engine + '-' + name), data = join(dir, 'sessions'), home = join(dir, 'home');
  await mkdir(dir);
  const patch = join(dir, 'patch.yml'), profile = join(dir, 'profile.json');
  const patches = [
    { id: 'llm-deepseek', config: { reasoningEffort: 'off', ...config } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
    { id: 'llm-retry', disabled: true }, { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
  ];
  await writeFile(patch, JSON.stringify(patches));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  const official = engine === 'official';
  const env = { ...environment, DSH_HOME: home, DSH_AGENTS_HOME: join(dir, 'agents-home'),
    DSH_TELEMETRY_DISABLED: '1', DEEPSEEK_BASE_URL: url + '/launch', DEEPSEEK_API_KEY: ambientKey,
    DSHR_FIXTURE_PORT: String(server.address().port),
    ...(namedKey === undefined ? {} : { [ref]: namedKey }) };
  const args = official ? ['--import', guard, stock, '--profile', 'headless', '--patch', patch]
    : ['headless', '--profile', profile];
  active = { path: expectedPath, key: expectedKey, calls: 0 };
  const result = await exec(official ? process.execPath : cli, [...args, '--json', '--', prompt],
    { cwd: dir, env, timeout: 40_000, maxBuffer: 4 * 1024 * 1024 })
    .then(value => ({ ...value, exit: 0 }), error => ({ ...error, exit: error.code }));
  if (active.failure) throw active.failure;
  assert.equal(active.calls, expectedPath === undefined ? 0 : 1);
  const output = result.stdout + result.stderr;
  for (const syntheticKey of [routeKey, ambientKey, 'bad key fixture']) {
    assert.ok(!output.includes(syntheticKey), 'credential was displayed');
  }
  if (expectedPath === undefined) {
    assert.equal(result.exit, 1, output);
    assert.ok(output.includes(name === 'dynamic-ref' ? 'apiKeyEnv' : ref), output);
    return { rejectedBeforeRequest: true, safeDiagnostic: true };
  }
  assert.equal(result.exit, 0, result.stderr);
  const records = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
  const id = records[0].sessionId;
  assert.ok(id);
  assert.equal(records.at(-1).text, chunks.join(''));
  await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try {
      const { events } = await handle.read();
      const request = events.find(event => event.type === 'request/header');
      assert.equal(request.data.header.config.provider, 'deepseek-official');
      const assistant = events.findLast(event => event.type === 'assistant/message');
      assert.ok(assistant && JSON.stringify(assistant.data).includes('Fixture '));
    } finally {
      await handle.close();
    }
  });
  const evidence = { requestPath: expectedPath, fixtureKeyMatched: true, originalLogReadback: true };
  if (!official && name === 'named') {
    await writeFile(patch, JSON.stringify(patches.filter(item => item.id !== 'session-title-llm')));
    active = { path: expectedPath, key: expectedKey, calls: 0, title: true };
    const refreshed = await exec(cli, ['title', '--profile', profile, '--session', id, '--refresh'],
      { cwd: dir, env, timeout: 40_000, maxBuffer: 4 * 1024 * 1024 });
    if (active.failure) throw active.failure;
    assert.equal(active.calls, 1, refreshed.stderr);
    assert.ok(refreshed.stdout.includes('Fixture acknowledged'));
    assert.ok(!refreshed.stdout.includes(routeKey) && !refreshed.stderr.includes(routeKey));
    evidence.originalTitleWorkerUsedSameRoute = true;
    patches[0].config.baseURL += '?invalid=1';
    await writeFile(patch, JSON.stringify(patches.filter(item => item.id !== 'session-title-llm')));
    active = { calls: 0 };
    await assert.rejects(exec(cli, ['title', '--profile', profile, '--session', id, '--refresh'],
      { cwd: dir, env, timeout: 10_000 }), error => error.code === 1 && error.stderr.includes('no query or fragment'));
    assert.equal(active.calls, 0);
    evidence.invalidTitleEndpointRejected = true;
  }
  return evidence;
}

try {
  const cases = {};
  const explicit = { baseURL: url + '/explicit', apiKeyEnv: ref };
  for (const engine of ['official', 'rust']) {
    cases[engine] = {
      named: await check(engine, 'named', explicit, '\uFEFF ' + routeKey + ' ', '/explicit/v1/messages', routeKey),
      fallback: await check(engine, 'fallback', {}, undefined, '/launch/v1/messages', ambientKey),
      missing: await check(engine, 'missing', explicit),
    };
  }
  cases.rust.invalid = await check('rust', 'invalid', explicit, 'bad key fixture');
  cases.rust.dynamic = await check('rust', 'dynamic-ref', { ...explicit, apiKeyEnv: { __jsExpr: 'unused' } });
  const proof = {
    upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    syntheticCredentialsAndLoopbackOnly: true, cases,
  };
  await writeFile(report, JSON.stringify(proof, null, 2) + '\n');
  console.log(JSON.stringify(proof));
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
  assert.equal(dirname(root), resolve(tmpdir()));
  assert.ok(basename(root).startsWith('dshr-model-connection-'));
  await rm(root, { recursive: true, force: true });
}
