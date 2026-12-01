import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [install, cli, report] = process.argv.slice(2).map(path => resolve(path));
assert.ok(install && cli && report);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
const packages = ['dsh-authorization', 'dsh-credentials-local', 'dsh-deepseek-account', 'dsh-llm-deepseek-account', 'dsh-llm-pi-ai'];
for (const name of ['dsh', 'dsh-app-boot', 'dsh-cmdline', ...packages]) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, version);
}
const boot = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-app-boot')));
const cmdline = await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-cmdline')));
const anchor = require.resolve('@deepseek-ai/dsh/package.json');
const root = await privateShellRoot(join(tmpdir(), 'dshr-account-provider-'));
const fixture = await readFile(new URL('./account-provider-fixture.mjs', import.meta.url), 'utf8');
let active;
const server = createServer(async (request, response) => {
  try {
    assert.ok(active);
    if (request.url === '/models') {
      assert.ok(request.headers['x-dsh-auth-token'] === 'synthetic-account-credential', 'catalog fixture auth differs');
      active.catalog++;
      return response.writeHead(200, { 'Content-Type': 'application/json' })
        .end(JSON.stringify({ data: [{ id: 'deepseek-flash', input_modalities: ['text'],
          api_capabilities: { anthropic_messages: {} } }] }));
    }
    const body = [];
    for await (const chunk of request) body.push(chunk);
    const input = JSON.parse(Buffer.concat(body));
    if (request.url === '/account/v1/messages') {
      assert.ok(request.headers['x-dsh-auth-token'] === 'synthetic-account-credential', 'account fixture auth differs');
      assert.equal(input.model, 'deepseek-flash');
      active.account++;
      if (active.account === 2) {
        return response.writeHead(401, { 'Content-Type': 'application/json' })
          .end(JSON.stringify({ error: { type: 'authentication_error', message: 'fixture rejected' } }));
      }
      return response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(messagesAnswer(input));
    }
    assert.equal(request.url, '/pi/v1/chat/completions');
    assert.equal(input.model, 'fixture-model');
    assert.ok(JSON.stringify(input.messages).includes('Return the fixture acknowledgement.'));
    const expected = 'Bearer synthetic-pi-key-00000000000' + (++active.pi);
    assert.ok(request.headers.authorization === expected, 'pi-ai used an unexpected credential');
    const base = { id: 'chat_fixture', object: 'chat.completion.chunk', created: 0, model: 'fixture-model' };
    const event = (delta, finish_reason) => 'data: ' + JSON.stringify({ ...base, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n';
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      .end(event({ role: 'assistant', content: 'Fixture ' }, null) + event({ content: 'acknowledged.' }, null)
        + event({}, 'stop') + 'data: [DONE]\n\n');
  } catch (error) {
    if (active) active.error = error;
    response.writeHead(500).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const endpoint = 'http://127.0.0.1:' + server.address().port;
process.env.DSHR_FIXTURE_PORT = String(server.address().port);
await import('./loopback-only.mjs');

const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));

async function inspect(engine) {
  const home = join(root, engine), name = 'account-fixture';
  const dir = join(home, 'profiles', name), config = join(dir, 'cordis.yml'), patch = join(dir, 'cordis.patch.yml');
  await mkdir(home);
  boot.initProfile(dir, ['@deepseek-ai/dsh-base', '@deepseek-ai/dsh-headless']);
  await writeFile(config, '[]\n');
  await writeFile(join(dir, 'account-provider-fixture.mjs'), fixture);
  const trace = join(home, 'trace.jsonl');
  process.env.DSH_HOME = home;
  process.env.DSH_TELEMETRY_DISABLED = '1';
  const env = { ...environment, DSH_TELEMETRY_DISABLED: '1' };
  active = { catalog: 0, account: 0, pi: 0 };
  for (const reopen of [false, true]) {
    await writeFile(patch, JSON.stringify([
      { id: 'authorization', disabled: false }, { id: 'credentials', disabled: false },
      { id: 'deepseek-account', disabled: false, config: { platformOrigin: endpoint, harnessOrigin: endpoint,
        inferenceOrigin: endpoint, allowLoopbackHttp: true, desktopPlatform: null } },
      { id: 'llm-deepseek-account', config: { baseURL: endpoint + '/account', thinking: 'disabled' } },
      { id: 'llm-pi-ai', config: { providers: { 'fixture-pi': { displayName: 'Fixture Pi',
        baseURL: endpoint + '/pi/v1', apiKeyEnv: 'DSHR_FIXTURE_PI_KEY', api: 'openai-completions',
        models: [{ id: 'fixture-model', contextWindow: 4096, maxTokens: 64 }] } } } },
      { id: 'llm-deepseek', disabled: true }, { id: 'agent-default-model', disabled: true },
      { id: 'llm-retry', disabled: true }, { id: 'session-title-llm', disabled: true },
      { insert: [{ id: 'account-provider-fixture', name: './account-provider-fixture.mjs',
        config: { trace, endpoint, reopen } }] },
    ]));
    if (engine === 'packaged') {
      const { stdout, stderr } = await exec(cli, ['profile', '--dsh-install', install, '--dsh-home', home,
        '--profile', name, '--plugins'], { cwd: home, env, timeout: 45_000, maxBuffer: 4 * 1024 * 1024 });
      assert.equal(JSON.parse(stdout).ok, true, stderr);
    } else {
      const profile = boot.loadProfileDirectory('dsh', dir, anchor);
      const profileContext = { dir, name, home, cwd: home, patchPath: patch, installAnchor: anchor,
        startedBundles: profile.layers.map(layer => layer.packageName), telemetryDisabledEnv: '1',
        overlays: [{ id: 'headless-runner', disabled: true }] };
      const resolution = await boot.createRuntimeResolution({ installAnchor: anchor, profile });
      const app = await boot.boot('dsh', config, boot.readProfilePatches('dsh', profileContext, profile), async ctx => {
        ctx.provide('profileContext', profileContext);
        cmdline.provideCmdline(ctx, { args: [], exit: () => assert.fail('unexpected application exit') });
        await ctx.plugin(boot.PluginPackages, { resolution });
      }, pathToFileURL(anchor).href);
      await app.fiber.dispose();
    }
    if (active.error) throw active.error;
    const lines = (await readFile(trace, 'utf8')).trim().split(/\r?\n/);
    assert.equal(lines.length, reopen ? 4 : 2, lines.join('\n'));
    assert.equal(lines.at(-1), 'unloaded');
  }
  assert.deepEqual({ account: active.account, pi: active.pi }, { account: 2, pi: 2 });
  assert.ok(active.catalog >= 1);
  const [first, , reopened] = (await readFile(trace, 'utf8')).trim().split(/\r?\n/);
  return { ...JSON.parse(first), ...JSON.parse(reopened), requests: { catalog: active.catalog, account: active.account, pi: active.pi } };
}

try {
  const packaged = await inspect('packaged');
  const official = await inspect('official');
  assert.deepEqual(packaged, official);
  const proof = { upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex').toUpperCase(),
    packages, scope: 'profile-admin-worker', syntheticCredentialsAndLoopbackOnly: true,
    identicalOfficialAndWorkerChecks: true, results: packaged };
  await writeFile(report, JSON.stringify(proof, null, 2) + '\n');
  console.log(JSON.stringify(proof));
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
  assert.equal(dirname(root), resolve(tmpdir()));
  assert.ok(basename(root).startsWith('dshr-account-provider-'));
  await rm(root, { recursive: true, force: true });
}
