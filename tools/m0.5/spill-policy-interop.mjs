import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { link, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';

import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [installArg, cliArg, report, trialArg = '0'] = process.argv.slice(2);
assert.ok(installArg && cliArg && report);
const trials = Number(trialArg);
assert.ok(Number.isSafeInteger(trials) && trials >= 0);
const install = resolve(installArg);
const cli = resolve(cliArg);
const version = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
for (const name of ['dsh', 'dsh-spill-policy', 'dsh-spill-local', 'dsh-tool-web']) {
  assert.equal(require('@deepseek-ai/' + name + '/package.json').version, version);
}
const official = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const parent = await mkdtemp(join(tmpdir(), 'dshr-spill-policy-'));
const workspace = join(parent, 'workspace');
await mkdir(workspace);
const marker = 'RECOVER_THE_MIDDLE_🦀_中文';
const text = ('前端 🦀 fixture line one\n').repeat(1550) +
  '\n' + marker + '\n' + ('后端 🐉 fixture line two\n').repeat(1550);
const notice = /\(Omitted (\d+) bytes\. Full formatted result stored at: (.*)\. Use read with offset\/limit, or grep this path to search within it\.\)$/s;
const task = 'Use the local spill-policy fixture.';
const budget = 320;
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
let active;

const server = createServer(async (req, res) => {
  try {
    if (req.method === 'GET' && req.url === '/fixture-page') {
      active.toolRequests++;
      return res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' }).end(text);
    }
    assert.equal(req.method, 'POST');
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    active.requestBytes.push(body.length);
    const input = JSON.parse(body);
    const index = active.requestBytes.length - 1;
    const results = input.messages.flatMap(message => message.content)
      .filter(block => block.type === 'tool_result' && active.ids.has(block.tool_use_id));
    assert.deepEqual(results.map(block => block.tool_use_id), index === 0 ? [] : [...active.ids]);
    active.modelResults = results;
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const answer = messagesAnswer(filtered, index === 0 ? active.calls : 'text', workspace, false, task);
    return res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    active.failure = error;
    res.writeHead(400).end();
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const endpoint = 'http://127.0.0.1:' + server.address().port;
const fetchCall = { name: 'web_fetch', id: 'fixture_fetch', args: { url: endpoint + '/fixture-page' } };

async function prepare(root, mode) {
  await mkdir(root);
  const data = join(root, 'sessions');
  const home = join(root, 'home');
  const patch = join(root, 'patch.yml');
  const profile = join(root, 'dshr.json');
  const artifactRoot = mode === 'default-root' ? join(data, 'search-results') : join(root, 'artifacts');
  if (mode === 'write-failure') await writeFile(artifactRoot, 'fixture store is a file');
  await writeFile(patch, JSON.stringify([
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { reasoningEffort: 'off' } },
    { id: 'spill-local', config: { ...(mode !== 'default-root' && { root: artifactRoot }), cleanupPeriodDays: 0 } },
    mode === 'inline' ? { id: 'spill-policy', disabled: true }
      : mode === 'default-root' ? { id: 'spill-policy' }
      : { id: 'spill-policy', config: { maxInlineTokens: mode === 'notice-overflow' ? 1 : budget } },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
    dshProfile: { name: 'headless', home, patches: [patch] } }));
  return { data, home, patch, profile, artifactRoot };
}

async function perform(engine, config, calls, id) {
  const native = engine === 'rust';
  const args = native ? ['headless', '--profile', config.profile, '--model', 'deepseek-flash',
    ...calls.flatMap(({ name }) => ['--allow-tool', name])] : [official, '--profile', 'headless', '--patch', config.patch];
  if (id) args.push('--session-id', id);
  active = { calls, ids: new Set(calls.map(call => call.id)), requestBytes: [], toolRequests: 0 };
  const started = performance.now();
  let output;
  try {
    output = await exec(native ? cli : process.execPath, [...args, '--json', '--', task],
      { cwd: workspace, timeout: 45_000, maxBuffer: 4 * 1024 * 1024, env: {
        ...env, DSH_HOME: config.home, DSH_AGENTS_HOME: join(dirname(config.home), 'agents'),
        DSH_TELEMETRY_MODE: 'DISABLED', DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: endpoint,
      } });
  } catch (error) {
    if (active.failure) throw active.failure;
    throw error;
  }
  if (active.failure) throw active.failure;
  const elapsedMs = performance.now() - started;
  const final = output.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
  assert.equal(final.type, 'final', JSON.stringify(final));
  assert.equal(final.reason.kind, 'completed');
  assert.equal(active.requestBytes.length, 2);
  const events = await withDshHistory(install, config.data, 'zstd', async store => {
    const handle = await store.open(final.sessionId, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  const results = events.filter(event => event.type === 'tool/result' && active.ids.has(event.data.message.toolCallId));
  assert.equal(results.length, calls.length);
  assert.deepEqual(results.map(event => event.data.message.content), active.modelResults.map(block => block.content));
  return { elapsedMs, id: final.sessionId, requestBytes: active.requestBytes, results, toolRequests: active.toolRequests };
}

async function fetchFixture(engine, name, mode) {
  const config = await prepare(join(parent, name), mode);
  const result = await perform(engine, config, [fetchCall]);
  assert.equal(result.toolRequests, 1);
  const [event] = result.results;
  assert.equal(event.data.message.isError, false);
  const preview = event.data.message.content[0].text;
  const match = notice.exec(preview);
  if (mode === 'compact' || mode === 'default-root') {
    assert.ok(match, preview.slice(-400));
    const locator = match[2];
    assert.equal(dirname(dirname(locator)).toLowerCase(), config.artifactRoot.toLowerCase());
    const expectedSessionDir = 'session-' + digest(result.id).slice(0, 12);
    assert.equal(dirname(locator), join(config.artifactRoot, expectedSessionDir));
    const full = await readFile(locator, 'utf8');
    assert.ok(full.includes(marker));
    assert.ok(!preview.includes(marker));
    assert.ok(4 + Math.ceil(preview.length / 4) <= (mode === 'default-root' ? 12_500 : budget));
    const retained = preview.slice(0, match.index).replace('\n\n[...]\n\n', '').trimEnd();
    assert.ok(Buffer.byteLength(full) - Number(match[1]) >= Buffer.byteLength(retained));
    return { config, result, preview, locator, full, omittedBytes: Number(match[1]) };
  }
  assert.equal(match, null);
  assert.ok(preview.includes(marker));
  return { config, result, full: preview };
}

function proof(row) {
  return { requestBytes: row.result.requestBytes, elapsedMs: row.result.elapsedMs,
    fullBytes: Buffer.byteLength(row.full), fullSha256: digest(row.full), originalLogReadback: true,
    ...(row.preview && { previewBytes: Buffer.byteLength(row.preview), omittedBytes: row.omittedBytes }) };
}

function retrievalCalls(row, suffix) {
  const offset = row.full.split('\n').findIndex(line => line.includes(marker)) + 1;
  assert.ok(offset > 1);
  return [
    { name: 'read', id: 'fixture_read_' + suffix, args: { file_path: row.locator, offset, limit: 1 } },
    { name: 'grep', id: 'fixture_grep_' + suffix, args: { path: row.locator, pattern: 'RECOVER_THE_MIDDLE' } },
  ];
}

async function recover(row, scenario, expected, engine = 'rust') {
  const calls = retrievalCalls(row, scenario);
  const result = await perform(engine, row.config, calls, scenario === 'foreign' ? undefined : row.result.id);
  assert.equal(result.toolRequests, 0);
  for (const event of result.results) {
    assert.equal(event.data.message.isError, !expected, JSON.stringify(event.data));
    const output = event.data.message.content[0].text;
    assert.equal(output.includes(marker), expected, output);
    if (!expected) assert.match(event.data.error.code, /SANDBOX_DENIED|SEARCH_PATH_DENIED/);
  }
  return true;
}

try {
  const original = await fetchFixture('original', 'orig-compact', 'compact');
  const native = await fetchFixture('rust', 'rust-compact', 'compact');
  const inline = await fetchFixture('rust', 'rust-inline', 'inline');
  assert.equal(native.full, original.full);
  assert.equal(native.full, inline.full);
  assert.equal(native.preview.replace(native.locator, '<spill>'), original.preview.replace(original.locator, '<spill>'));
  assert.equal(native.omittedBytes, original.omittedBytes);
  assert.ok(native.result.requestBytes[1] < inline.result.requestBytes[1]);
  const currentReadAndGrep = await recover(native, 'current', true);
  const originalSpillAdopted = await recover(original, 'adopted', true);
  const originalRecoversNativeSpill = await recover(native, 'stock_resume', true, 'original');
  const foreignSessionDenied = await recover(native, 'foreign', false);
  await link(native.locator, join(dirname(native.config.home), 'fixture-hardlink.txt'));
  const hardlinkDenied = await recover(native, 'hardlink', false);
  const seededRoot = await fetchFixture('rust', 'rust-default-root', 'default-root');
  await recover(seededRoot, 'default_root', true);
  assert.equal(seededRoot.full, inline.full);
  const failed = await fetchFixture('rust', 'rust-write-failure', 'write-failure');
  const tiny = await fetchFixture('rust', 'rust-notice-overflow', 'notice-overflow');
  assert.equal(failed.full, inline.full);
  assert.equal(tiny.full, inline.full);

  const samples = [];
  const modes = ['original', 'compact', 'inline'];
  for (let i = 0; i < (trials ? 2 + trials : 0); i++) {
    const values = {};
    const offset = i % modes.length;
    const order = [...modes.slice(offset), ...modes.slice(0, offset)];
    if (i % 2) order.reverse();
    for (const mode of order) {
      await setTimeout(125);
      const original = mode === 'original';
      const policy = original ? 'compact' : mode;
      const row = await fetchFixture(original ? 'original' : 'rust', 'bench-' + i + '-' +
        (original ? 'orig-' : 'rust-') + policy, policy);
      values[mode] = proof(row);
    }
    assert.equal(values.inline.fullSha256, values.compact.fullSha256);
    assert.equal(values.original.fullSha256, values.compact.fullSha256);
    assert.equal(values.original.omittedBytes, values.compact.omittedBytes);
    if (i >= 2) samples.push(values);
  }
  const summary = samples.length ? Object.fromEntries(modes.map(mode => {
    const durations = samples.map(sample => sample[mode].elapsedMs).toSorted((a, b) => a - b);
    return [mode, { p50Ms: durations[Math.ceil(samples.length * .5) - 1],
      p95Ms: durations[Math.ceil(samples.length * .95) - 1], finalRequestBytes: samples[0][mode].requestBytes[1] }];
  })) : undefined;
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version,
    cliSha256: digest(await readFile(cli)), budget, cases: {
      original: proof(original), native: proof(native), inline: proof(inline),
      samePreviewAndFullBytes: true, currentReadAndGrep, originalSpillAdopted, originalRecoversNativeSpill,
      foreignSessionDenied, hardlinkDenied, defaultRoot: proof(seededRoot),
      saveFailureKeptInline: true, noticeOverflowKeptInline: true,
    }, ...(summary && { perf: { trials, summary, samples } }) }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
