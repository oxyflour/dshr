import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { gunzipSync } from 'node:zlib';
import { withDshHistory } from './session-history-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg && report);
const install = resolve(installArg), cli = resolve(cliArg);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
const load = async (name, expected = version) => {
  const pkg = '@deepseek-ai/' + name;
  assert.equal(require(pkg + '/package.json').version, expected);
  return import(pathToFileURL(require.resolve(pkg)));
};
assert.equal(require('@deepseek-ai/dsh/package.json').version, version);
const { resolveTelemetryPatch } = await load('dsh-app-boot');
assert.deepEqual(resolveTelemetryPatch('0', true), { id: 'session-telemetry-otel', disabled: true });
assert.equal(resolveTelemetryPatch('', true), undefined);
const root = await mkdtemp(join(tmpdir(), 'dshr-feedback-otel-'));
const home = join(root, 'home'), workspace = join(root, '中文工作区'), data = join(root, 'sessions');
await Promise.all([mkdir(home), mkdir(workspace)]);
const anonymousId = '12345678-1234-4321-9876-abcdefabcdef';
await writeFile(join(home, '.anonymous-user-id'), anonymousId + '\n');
const sessionId = 'otel-feedback';
const run = promisify(execFile);
const script = join(root, 'offline.json');
await writeFile(script, JSON.stringify([{ text: ['Offline reply.'] }]));

const received = new Map(), failures = [];
const newHold = () => ({ accepted: Promise.withResolvers(), release: Promise.withResolvers() });
let hold;
const server = createServer(async (request, reply) => {
  try {
    assert.equal(request.method, 'POST');
    assert.match(request.headers['content-type'], /^application\/json\b/);
    assert.equal(request.headers['content-encoding'], 'gzip');
    assert.deepEqual(request.headers['x-fixture'], 'local-feedback-only');
    assert.equal(request.headers['x-api-key'], undefined);
    const bytes = [];
    for await (const chunk of request) bytes.push(chunk);
    const decoded = gunzipSync(Buffer.concat(bytes));
    assert.ok(decoded.byteLength <= 4_096);
    const records = [];
    for (const resource of JSON.parse(decoded).resourceLogs) {
      const attributes = Object.fromEntries(resource.resource.attributes.map(({ key, value }) => [key, value.stringValue]));
      assert.equal(attributes['user.id'], anonymousId);
      assert.ok(attributes['service.name']);
      for (const stream of resource.scopeLogs) {
        assert.equal(stream.scope.name, '@deepseek-ai/dsh-session-telemetry-otel');
        assert.equal(stream.scope.version, version);
        for (const record of stream.logRecords) {
          assert.equal(record.body.stringValue, 'session-log');
          const content = record.attributes.find(attribute => attribute.key === 'content');
          const event = JSON.parse(content.value.stringValue);
          records.push({ event, attributes: record.attributes, severityNumber: record.severityNumber });
        }
      }
    }
    const requests = received.get(request.url) ?? [];
    received.set(request.url, requests);
    requests.push({ bytes: decoded.byteLength, records });
    if (request.url === '/hold') {
      hold.accepted.resolve();
      await hold.release.promise;
    }
    if (request.url === '/timeout') return;
    reply.writeHead(request.url === '/failure' ? 400 : 200, { 'Content-Type': 'application/json' }).end('{}');
  } catch (error) {
    failures.push(error.message);
    reply.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const endpoint = 'http://127.0.0.1:' + server.address().port;
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'home', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'), DSH_TELEMETRY_MODE: 'FEEDBACK_ONLY',
  DSH_TELEMETRY_OTLP_URL: endpoint + '/ambient', DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: 'fixture-must-not-be-forwarded' });

const eventsAt = path => (received.get(path) ?? []).flatMap(request => request.records);
const config = path => ({ mode: 'FEEDBACK_ONLY', maxRequestBytes: 4_096, shutdownTimeoutMillis: 2_000,
  exporter: { url: endpoint + path, compression: 'gzip', headers: { 'x-fixture': 'local-feedback-only' }, timeoutMillis: 1_000 },
  processor: { scheduledDelayMillis: 60_000, maxQueueSize: 100, maxExportBatchSize: 32, exportTimeoutMillis: 1_000 } });
async function lookup(id = sessionId) {
  return withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return { meta: handle.header, inheritedEventCount: handle.inheritedEventCount, events: (await handle.read()).events }; }
    finally { await handle.close(); }
  });
}

async function execute(args, expected = 0, environment = env) {
  try {
    const result = await run(cli, args, { cwd: workspace, env: environment, timeout: 25_000, maxBuffer: 4 * 1024 * 1024 });
    assert.equal(expected, 0, result.stdout);
    return result;
  } catch (error) {
    assert.equal(error.code, expected, error.stderr ?? error.message);
    return error;
  }
}

async function feedback(label, text, telemetry, options = {}) {
  const patch = join(root, label + '.yml'), profile = join(root, label + '.json');
  await writeFile(patch, JSON.stringify(telemetry === undefined ? [] : [{
    id: 'session-telemetry-otel', config: telemetry,
  }]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  return execute(['run', '--profile', profile, '--session', options.id ?? sessionId, '--json',
    ...(options.persistence ? ['--persistence', options.persistence] : []),
    ...(options.cancel ? ['--cancel-after-ms', '0'] : []),
    '--', '/feedback ' + text], options.exit ?? 0,
  options.optOut === undefined ? env : { ...env, DSH_TELEMETRY_DISABLED: options.optOut });
}

function checkCapture(path, snapshot) {
  const cut = snapshot.events.findLastIndex(event => event.type === 'feedback/record');
  assert.ok(cut >= snapshot.inheritedEventCount);
  const delivered = eventsAt(path);
  assert.deepEqual(delivered.map(record => record.event), snapshot.events.slice(0, cut + 1));
  assert.ok(delivered.every(record => record.attributes.some(attribute =>
    attribute.key === 'session.id' && attribute.value.stringValue === snapshot.meta.id)));
  return delivered.map(record => record.event);
}

async function publishFromOriginal(snapshot, through) {
  const [{ Context }, { default: Sessions, Session }, { default: OTel }, { default: Reporter }] = await Promise.all([
    load('cordis', '4.1.0'), load('dsh-session'), load('dsh-otel'), load('dsh-session-telemetry-otel'),
  ]);
  const originalHome = process.env.DSH_HOME;
  process.env.DSH_HOME = home;
  const ctx = new Context();
  try {
    await ctx.plugin(Sessions);
    await ctx.plugin(OTel);
    await ctx.plugin(Reporter, config('/stock'));
    const session = Session.fromRestore(snapshot.meta.id, snapshot.events.slice(0, through.length),
      snapshot.meta, snapshot.inheritedEventCount, 'detached', ctx.sessions.messageProjections);
    // Exercise the locked native session/event listener with its canonical in-memory event.
    ctx.emit('session/event', session, session.eventAt(through.at(-1).seq));
  } finally {
    await ctx.fiber.dispose();
    if (originalHome === undefined) delete process.env.DSH_HOME;
    else process.env.DSH_HOME = originalHome;
  }
}

try {
  await execute(['run', '--data-dir', data, '--session', sessionId, '--script', script,
    '--', '合成测试会话 😀']);
  await feedback('default', 'default stays local');
  await feedback('disabled', 'disabled stays local', { ...config('/disabled'), mode: 'DISABLED' });
  await feedback('env-opt-out', 'opt-out stays local', config('/env-opt-out'), { optOut: '0' });
  await feedback('empty', '', config('/empty'), { exit: 1 });
  const beforeCancel = await lookup();
  await feedback('cancelled', 'cancelled before writing', config('/cancelled'), { cancel: true, exit: 130 });
  assert.deepEqual(await lookup(), beforeCancel);
  assert.equal(received.size, 0);

  const result = await feedback('explicit', '已明确提交的测试反馈 🦀', config('/rust'), { optOut: '' });
  assert.equal(JSON.parse(result.stdout).kind, 'success');
  assert.equal(result.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length, 1);
  assert.ok(received.has('/rust'), JSON.stringify({ errors: failures, stderr: result.stderr }));
  const snapshot = await lookup();
  const prefix = checkCapture('/rust', snapshot);
  assert.ok(received.get('/rust').length > 1, 'fixture needs multiple byte-bounded batches');
  assert.equal(snapshot.events.at(-1).type, 'command/done');
  await publishFromOriginal(snapshot, prefix);
  assert.deepEqual(eventsAt('/rust'), eventsAt('/stock'));
  await execute(['run', '--profile', join(root, 'explicit.json'), '--session', sessionId, '--script', script,
    '--', 'Reopen the session with reporting enabled.']);
  assert.equal(eventsAt('/rust').length, prefix.length);

  await feedback('original-store', 'same contract with original persistence', config('/original-store'), { persistence: 'dsh' });
  checkCapture('/original-store', await lookup());

  // Start a second writer while the collector holds the first feedback HTTP reply.
  hold = newHold();
  const delayed = config('/hold');
  delayed.shutdownTimeoutMillis = 5_000;
  delayed.exporter.timeoutMillis = 4_000;
  const uploading = feedback('writer-released', 'capture cut before later writer', delayed);
  try {
    await Promise.race([hold.accepted.promise, uploading.then(() => assert.fail('collector did not see feedback'))]);
    await execute(['run', '--data-dir', data, '--session', sessionId, '--script', script, '--', 'Later writer appended.']);
  } finally {
    hold.release.resolve();
  }
  await uploading;
  const next = await lookup();
  const heldPrefix = checkCapture('/hold', next);
  assert.ok(next.events.slice(heldPrefix.length).some(event => JSON.stringify(event).includes('Later writer appended.')));
  assert.ok(!heldPrefix.some(event => JSON.stringify(event).includes('Later writer appended.')));

  const failure = await feedback('rejected-collector', 'local receipt after collector refusal', config('/failure'));
  assert.equal(JSON.parse(failure.stdout).kind, 'success');
  assert.ok(eventsAt('/failure').length > 0);
  const deadline = config('/timeout');
  deadline.shutdownTimeoutMillis = 200;
  deadline.exporter.timeoutMillis = 850;
  const stallStarted = performance.now();
  const timedOut = await feedback('collector-timeout', 'local receipt after collector timeout', deadline);
  assert.equal(JSON.parse(timedOut.stdout).kind, 'success');
  assert.ok(eventsAt('/timeout').length > 0);
  assert.ok(performance.now() - stallStarted < 5_000);
  const misconfigured = await feedback('endpoint-missing', 'local receipt after missing endpoint', { mode: 'FEEDBACK_ONLY' });
  assert.equal(JSON.parse(misconfigured.stdout).kind, 'success');
  assert.match(misconfigured.stderr, /exporter\.url is required/);
  assert.equal((await lookup()).events.at(-2).data.text, 'local receipt after missing endpoint');

  const childId = randomUUID();
  const childSeed = snapshot.events;
  await withDshHistory(install, data, 'zstd', async store => {
    const handle = await store.create({ ...snapshot.meta, id: childId, origin: 'subagent',
      parentSession: sessionId, isSeeded: true, delegationDepth: 1 }, { inheritedEventCount: childSeed.length });
    try {
      await handle.append([...childSeed, { type: 'session/end-seed', seq: childSeed.length,
        time: childSeed.at(-1).time, data: { inherited: true } }]);
    } finally {
      await handle.close();
    }
  });
  await feedback('child-local', 'no upload for inherited feedback on reopen', undefined, { id: childId });
  await feedback('child-enabled', 'fresh child feedback authorizes its prefix', config('/child'), { id: childId });
  const child = await lookup(childId);
  assert.equal(child.inheritedEventCount, childSeed.length);
  const childPrefix = checkCapture('/child', child);
  assert.deepEqual(childPrefix.slice(0, childSeed.length), childSeed);

  assert.deepEqual(failures, []);
  assert.deepEqual([...received.keys()].sort(), ['/child', '/failure', '/hold', '/original-store', '/rust', '/stock', '/timeout']);
  await writeFile(resolve(report), JSON.stringify({
    upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    defaultDisabledAndInvalidCommandsStayLocal: true, cancellationPreservedLog: true,
    authorizationRequiresNewOwnedFeedback: true, originalEventListenerMatches: true, originalPersistenceReadback: true,
    nonemptyGlobalOptOutOverridesExplicitConfig: true,
    sessionWriterReleasedBeforeTransport: true, failedTransportPreservedFeedback: true, sameWorkerForCommandAndTelemetry: true,
    restoredSessionDoesNotResendHistoricalFeedback: true, stalledCollectorDoesNotBlockCommand: true,
    inheritedEvents: child.inheritedEventCount, canonicalFeedbackEvents: prefix.length,
    submittedBytesByEndpoint: Object.fromEntries([...received].map(([path, requests]) => [path, requests.map(request => request.bytes)])),
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
