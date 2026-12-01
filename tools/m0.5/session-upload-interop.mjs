import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [installArg, cliArg, report] = process.argv.slice(2);
assert.ok(installArg && cliArg && report);
const install = resolve(installArg), cli = resolve(cliArg);
const require = createRequire(join(install, 'package.json'));
const upstreamVersion = '0.2.2-rc.5';
for (const name of ['dsh', 'dsh-session-log-deepseek', 'dsh-deepseek-llm-api-extensions']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, upstreamVersion);
}

const root = await mkdtemp(join(tmpdir(), 'dshr-session-upload-'));
const dataDir = join(root, 'sessions'), workspace = join(root, 'workspace'), home = join(root, 'home');
const profile = join(root, 'profile.json'), patch = join(root, 'override.yml');
const stock = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const marker = 'session-log-deepseek/delivery-accepted';
await mkdir(workspace);
await writeFile(profile, JSON.stringify({ dataDir, dshInstall: install,
  dshProfile: { name: 'headless', home, patches: [patch] } }));
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DEEPSEEK_API_KEY: fixtureKey, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents-home'),
  DSH_TELEMETRY_MODE: 'DISABLED' });

const configure = (logConfig, disabled = false) => writeFile(patch, JSON.stringify([
  { id: 'session-persistence-jsonl', config: { root: dataDir, compression: 'zstd' } },
  { id: 'agent-instructions', disabled: true }, { id: 'session-title-llm', disabled: true },
  { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
  { id: 'llm-retry', disabled: true }, { id: 'plugin-package-inventory-deepseek', disabled: true },
  ...(logConfig === undefined && !disabled ? [] : [{ id: 'session-log-deepseek', disabled, config: logConfig }]),
]));

let active;
const server = createServer(async (request, response) => {
  try {
    assert.ok(active);
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const body = [];
    for await (const chunk of request) body.push(chunk);
    const input = JSON.parse(Buffer.concat(body));
    assert.equal(input.model, 'deepseek-flash');
    assert.equal(input.dsh_plugin_packages, undefined);
    active.requests.push(input.dsh_session_log);
    if (active.mode === 'denied') {
      response.writeHead(400, { 'Content-Type': 'application/json' })
        .end(JSON.stringify({ error: { type: 'invalid_request_error', message: 'fixture denied' } }));
    } else if (active.mode === 'truncated') {
      response.writeHead(201, { 'Content-Type': 'text/event-stream' }).end();
    } else {
      const answer = messagesAnswer(input, 'text', workspace, false, active.expect);
      response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
    }
  } catch (error) {
    if (active) active.error = error;
    response.writeHead(500).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
env.DEEPSEEK_BASE_URL = 'http://127.0.0.1:' + server.address().port;

let id;
const cases = {};
const run = (exe, args) => exec(exe, args, { cwd: workspace, env, timeout: 45_000, maxBuffer: 4 * 1024 * 1024 });
const history = () => withDshHistory(install, dataDir, 'zstd', async store => {
  const handle = await store.open(id, 'read');
  try { return { header: handle.header, events: (await handle.read()).events }; }
  finally { await handle.close(); }
});
const receipts = events => events.filter(event => event.type === marker);
const watermark = events => Math.max(-1, ...receipts(events)
  .filter(event => event.data.sessionId === id && event.data.sessionFormatVersion === 4)
  .map(event => event.data.throughSeq));

function wireHeader({ header, events }) {
  const { version, id, createdAt, cwd, parentSession, isSeeded, origin, delegationDepth, agentPreset } = header;
  const seedLength = isSeeded ? events.findLastIndex(event => event.type === 'session/end-seed' && event.data.inherited === true) : undefined;
  return JSON.parse(JSON.stringify({ version, id, createdAt, cwd, parentSession, seedLength, origin, delegationDepth, agentPreset }));
}

async function exercise(label, { original = false, expectedExit = 0, mode, upload = true, accepted = upload,
  compact = false, argument = label, cancel = false, expectedThrough } = {}) {
  const before = id ? await history() : { events: [] };
  const opening = !id;
  active = { mode, expect: compact ? 'structured checkpoint' : label, requests: [] };
  const nativeArgs = [compact ? 'compact' : 'run', '--profile', profile, '--workspace', workspace, '--session', id,
    ...(cancel ? ['--cancel-after-ms', '0'] : []), ...(compact ? [] : ['--', argument])];
  const stockArgs = [stock, '--profile', 'headless', '--patch', patch,
    ...(opening ? ['--json'] : ['--session-id', id]), '--', argument];
  const result = await run(original ? process.execPath : cli, original ? stockArgs : nativeArgs).catch(error => {
    if (active.error) throw active.error;
    assert.equal(error.code, expectedExit, error.stderr);
    return { failed: true };
  });
  if (active.error) throw active.error;
  assert.equal(Boolean(result.failed), expectedExit !== 0, label);
  assert.equal(active.requests.length, cancel ? 0 : 1, label);
  if (opening) {
    const rows = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    assert.equal(rows[0].type, 'session');
    id = rows[0].sessionId;
    assert.ok(id);
    assert.equal(rows.at(-1).text, chunks.join(''));
  } else if (expectedExit === 0 && !compact) {
    assert.equal(result.stdout.trim(), chunks.join(''));
  }

  const after = await history();
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
  const delivery = active.requests[0];
  assert.equal(Boolean(delivery), upload, label);
  if (delivery) {
    const { version, sessionFormatVersion, session, afterSeq, throughSeq, events } = delivery;
    assert.equal(version, 1);
    assert.equal(sessionFormatVersion, after.header.version);
    const expectedHeader = wireHeader(after);
    // A fresh original Session omits depth until the persistence header supplies the default.
    if (opening && original && expectedHeader.delegationDepth === 0) delete expectedHeader.delegationDepth;
    assert.deepEqual(session, expectedHeader);
    assert.equal(afterSeq, watermark(before.events));
    assert.ok(throughSeq > afterSeq);
    if (expectedThrough !== undefined) assert.equal(throughSeq, expectedThrough);
    assert.deepEqual(events, after.events.slice(afterSeq + 1, throughSeq + 1));
  }
  const added = receipts(after.events.slice(before.events.length));
  assert.equal(added.length, Number(accepted), label);
  if (accepted) {
    assert.ok(added[0].seq > delivery.throughSeq);
    assert.deepEqual(added[0].data, { sessionId: id, sessionFormatVersion: 4, throughSeq: delivery.throughSeq });
  }
  if (compact) {
    assert.ok(after.events.slice(before.events.length).some(event => event.type === 'compaction/summary'));
  }
  cases[label] = { original, uploaded: upload, accepted, expectedExit,
    ...(delivery && { afterSeq: delivery.afterSeq, throughSeq: delivery.throughSeq, events: delivery.events.length,
      bytes: Buffer.byteLength(JSON.stringify(delivery)) }) };
}

try {
  await configure({ enabled: true });
  await exercise('Official first turn', { original: true });
  await exercise('Rust resumes official watermark');
  await exercise('Official resumes Rust watermark', { original: true });

  await configure();
  const unconfiguredPrompt = 'Rust with the untouched profile 中文 🚀';
  await exercise(unconfiguredPrompt, { upload: false });
  await configure({ enabled: false });
  await exercise('Rust with upload disabled', { upload: false });
  await configure({ enabled: true }, true);
  await exercise('Rust with the plugin disabled', { upload: false });

  await configure({ enabled: true, maxBytes: 1 });
  await exercise('Oversized first pending event', { upload: false });
  const beforePartial = await history();
  const afterSeq = watermark(beforePartial.events);
  const throughSeq = beforePartial.events.findIndex(event => event.type === 'user/message'
    && event.data.content[0].text === unconfiguredPrompt);
  assert.ok(throughSeq > afterSeq + 1);
  const maxBytes = Buffer.byteLength(JSON.stringify({ version: 1, sessionFormatVersion: 4,
    session: wireHeader(beforePartial), afterSeq, throughSeq, events: beforePartial.events.slice(afterSeq + 1, throughSeq + 1) }));
  await configure({ enabled: true, maxBytes });
  await exercise('Prefix with Unicode fits exactly', { expectedThrough: throughSeq });
  assert.equal(cases['Prefix with Unicode fits exactly'].bytes, maxBytes);

  await configure({ enabled: true });
  await exercise('Non success retains watermark', { mode: 'denied', accepted: false, expectedExit: 1 });
  await exercise('HTTP 201 accepted with broken stream', { mode: 'truncated', expectedExit: 1 });
  await exercise('Independent process resumes after 201');
  await exercise('Cancelled before transport', { cancel: true, upload: false, expectedExit: 130 });
  await exercise('Large user turn', { argument: 'Large user turn ' + '合成用于压缩的上下文。'.repeat(800) });
  await exercise('Manual compaction with metadata', { compact: true });

  await writeFile(report, JSON.stringify({ upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
    exactCanonicalEventsReadByOriginalPackage: true, stockAndRustWatermarkAdoption: true,
    budgetPartialAndExactBoundary: true, noUploadWithoutExplicitEnabled: true, cases,
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
