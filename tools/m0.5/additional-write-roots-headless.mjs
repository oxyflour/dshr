import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, symlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';

const [installation, report, candidate] = process.argv.slice(2);
assert.ok(installation && report, 'pass the locked DSH installation and output path');
const install = resolve(installation);
const cli = candidate && resolve(candidate);
const require = createRequire(join(install, 'package.json'));
const version = '0.2.2-rc.5';
for (const pkg of ['dsh', 'dsh-headless', 'dsh-sandbox-policy', 'dsh-fs-sandbox', 'dsh-tool-fs']) {
  assert.equal(require(`@deepseek-ai/${pkg}/package.json`).version, version);
}
const stock = require.resolve('@deepseek-ai/dsh/package.json').replace(/package\.json$/, 'lib/bin.js');
const guard = new URL('./loopback-only.mjs', import.meta.url).href;
const trials = Number(process.env.DSHR_TEST_WRITABLE_ROOT_TRIALS ?? 0);
const meter = process.env.DSHR_PROCESS_TREE_EXE;
assert.ok(Number.isSafeInteger(trials) && trials >= 0 && (!trials || cli && meter));
const scratch = await privateShellRoot(join(tmpdir(), 'dshr-writable-roots-'));
const inherited = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const payload = 'isolated fixture with writable roots\n';
let active;
const server = createServer(async (request, response) => {
  const run = active;
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    const bytes = [];
    for await (const part of request) bytes.push(part);
    const input = JSON.parse(Buffer.concat(bytes));
    const index = run.requests++;
    if (index === 0) {
      run.context = JSON.stringify([input.system, input.messages]);
      assert.ok(run.calls.every(call => input.tools.some(tool => tool.name === call.name)));
    }
    for (const result of input.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result')) {
      if (run.calls.some(call => call.id === result.tool_use_id)) run.results.set(result.tool_use_id, result);
    }
    const current = run.calls[index];
    const filtered = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    response.writeHead(200, { 'Content-Type': 'text/event-stream' });
    response.end(messagesAnswer(filtered, current ? [current] : 'text', undefined, false, run.task));
  } catch (error) {
    run.failure ??= error;
    if (!response.headersSent) response.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
const endpoint = 'http://127.0.0.1:' + server.address().port;

async function approveOne(executable, args, options, expectedPath) {
  const child = spawn(executable, args, { ...options, stdio: ['pipe', 'pipe', 'pipe'] });
  const exited = once(child, 'close');
  const output = [];
  let stderr = '';
  let approved;
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  child.stdin.on('error', error => { if (error.code !== 'EPIPE') child.kill(); });
  try {
    for await (const line of createInterface({ input: child.stdout })) {
      output.push(line);
      const record = JSON.parse(line);
      if (record.type !== 'approval_request') continue;
      assert.equal(approved, undefined);
      assert.equal(record.path, expectedPath);
      assert.equal(record.mode, 'workspace-write');
      approved = record.id;
      child.stdin.write(JSON.stringify({ id: approved, decision: 'allow-once' }) + '\n');
    }
  } catch (error) {
    child.kill();
    throw error;
  } finally {
    child.stdin.end();
  }
  const [code] = await exited;
  assert.equal(code, 0, stderr);
  assert.ok(approved, 'expected the one-time approval request');
  return { stdout: output.join('\n'), stderr, approved };
}

async function fixtures(engine, measured = false) {
  const root = await mkdtemp(join(scratch, `${engine}-`));
  const workspace = join(root, 'workspace');
  const first = join(root, '授权 1');
  const second = join(root, 'grant 2');
  const outside = join(root, 'outside');
  const alias = join(root, 'alias');
  const data = join(root, 'sessions');
  const temp = join(root, 'process-temp');
  const patch = join(root, 'profile.patch.yml');
  const profile = join(root, 'profile.json');
  const home = join(root, 'home');
  await Promise.all([workspace, first, second, outside, temp].map(path => mkdir(path)));
  await symlink(second, alias, 'junction');
  await symlink(outside, join(first, 'linked'), 'junction');
  const common = [
    { id: 'session-title-llm', disabled: true },
    { id: 'agent-instructions', disabled: true },
    { id: 'plugin-package-inventory-deepseek', config: { enabled: false } },
    { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
    { id: 'llm-deepseek', config: { baseURL: endpoint, reasoningEffort: 'off' } },
  ];
  await writeFile(patch, JSON.stringify(common));
  const env = { ...inherited, TEMP: temp, TMP: temp, DSH_HOME: home, DSH_AGENTS_HOME: join(root, 'agents'),
    DSH_TELEMETRY_DISABLED: '1', DSHR_BENCH_IPC: '1', DEEPSEEK_API_KEY: fixtureKey,
    DSHR_FIXTURE_PORT: String(server.address().port) };

  async function run({ label, roots = [], configRoots, calls = [], preset = 'workspace-write', reject, previous, approve }) {
    const task = `Run the isolated writable roots fixture ${label}.`;
    const overlay = configRoots === undefined ? patch : join(root, `${label}.patch.yml`);
    if (configRoots !== undefined) await writeFile(overlay, JSON.stringify([...common, {
      id: 'sandbox-policy', config: { additionalWritableRoots: configRoots },
    }]));
    const backend = engine !== 'official';
    if (backend) await writeFile(profile, JSON.stringify({ dshInstall: install, dataDir: data,
      dshProfile: { name: 'headless', home, patches: [overlay] } }));
    const names = [...new Set(calls.map(call => call.name))];
    active = { task, calls, requests: 0, results: new Map() };
    const entry = backend ? ['headless', '--profile', profile, '--model', 'deepseek-flash',
      ...names.flatMap(name => ['--allow-tool', name]), ...(engine === 'node' ? ['--mutation-backend', 'dsh', '--read-backend', 'dsh'] : [])]
      : ['--import', guard, stock, '--profile', 'headless', '--patch', overlay];
    const args = [...entry, '--permission-mode', preset, '--approval-policy', approve ? 'ask' : 'never',
      ...(approve ? ['--approval-stdio'] : []), '--json',
      ...roots.flatMap(path => ['--add-dir', path]), ...(previous ? ['--session-id', previous.id] : []), '--', task];
    const launched = performance.now();
    const options = { cwd: workspace, env, timeout: 45_000, maxBuffer: 4 * 1024 * 1024 };
    const executable = backend ? cli : process.execPath;
    const result = approve ? await approveOne(executable, args, options, approve)
      : await exec(measured ? meter : executable, measured ? [executable, ...args] : args, options).catch(error => {
        if (!reject || error.code !== 1) throw active.failure ?? error;
        return { ...error, code: error.code };
      });
    const elapsedMs = performance.now() - launched;
    if (active.failure) throw active.failure;
    if (reject) {
      assert.equal(result.code, 1, result.stdout);
      assert.equal(active.requests, 0);
      assert.match(result.stdout + result.stderr, reject);
      return { label, noModelRequest: true };
    }
    const stream = result.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    const final = stream.at(-1);
    const id = final.sessionId;
    assert.equal(final.reason.kind, 'completed');
    assert.equal(active.requests, calls.length + 1);
    assert.equal(active.results.size, calls.length);
    const events = await withDshHistory(install, data, 'zstd', async store => {
      const handle = await store.open(id, 'read');
      try { return (await handle.read()).events; } finally { await handle.close(); }
    });
    if (previous) {
      assert.equal(id, previous.id);
      assert.deepEqual(events.slice(0, previous.events.length), previous.events);
    }
    const outcomes = events.slice(previous?.events.length ?? 0).filter(event => event.type === 'tool/result')
      .map(event => ({ id: event.data.message.toolCallId, error: event.data.error?.code ?? null,
        failed: event.data.message.isError === true }));
    assert.deepEqual(outcomes.map(outcome => outcome.id), calls.map(call => call.id));
    assert.deepEqual(outcomes.map(outcome => outcome.failed), calls.map(call => Boolean(call.fails)),
      JSON.stringify([...active.results.values()]));
    const shellBoundary = label === 'powershell-boundary';
    if (shellBoundary) {
      const text = JSON.stringify(active.results.get('fixture_shell')?.content);
      assert.match(text, /file access denied under workspace-write mode/i);
      assert.match(text, /exit code: 1/i);
    }
    if (approve) {
      const settled = events.filter(event => event.type === 'approval/decided');
      assert.equal(settled.length, 1);
      assert.deepEqual(settled[0].data, { id: result.approved, outcome: 'allowed-once' });
    }
    const context = events.findLast(event => event.type === 'user/message' && event.data.source?.kind === 'runtime-context');
    const policy = context?.data.source.sections?.find(section => section.name === 'sandbox:policy');
    const resources = measured && result.stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_PROCESS_TREE '));
    if (measured) assert.ok(resources, result.stderr);
    return { id, events, proof: { label, elapsedMs, outcomes, persistedByOriginalReader: true,
      extraDirectoriesInPolicy: policy?.text.includes('Additional writable directories:') ?? false,
      directoriesSentToModel: active.context.includes('Additional writable directories:'),
      ...(approve && { oneTimeApproval: true }),
      ...(shellBoundary && { processSandboxDenied: true }),
      ...(resources && { processTree: JSON.parse(resources.slice('DSHR_PROCESS_TREE '.length)) }),
      workers: result.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length } };
  }

  const write = (id, path, fails = false) => ({ id, name: 'write', args: { file_path: path, content: payload }, fails });
  const checkMissing = path => assert.rejects(readFile(path), { code: 'ENOENT' });
  const belowFirst = join(first, 'nested', 'file.txt');
  const belowSecond = join(second, 'file.txt');
  if (measured) {
    const sample = await run({ label: 'measured', roots: [first, second],
      calls: [write('fixture_grant_one', relative(workspace, belowFirst)), write('fixture_grant_two', belowSecond)] });
    assert.equal(await readFile(belowFirst, 'utf8'), payload);
    assert.equal(await readFile(belowSecond, 'utf8'), payload);
    return sample.proof;
  }
  const untouched = join(outside, 'untouched.txt');
  const initial = await run({ label: 'granted', roots: [first, second, first], calls: [
    write('fixture_grant_one', relative(workspace, belowFirst)), write('fixture_grant_two', belowSecond),
    { id: 'fixture_read', name: 'read', args: { file_path: belowSecond } },
    { id: 'fixture_edit', name: 'edit', args: { file_path: belowSecond, old_string: payload.trim(), new_string: 'edited fixture' } },
    write('fixture_ungranted', untouched, true),
    write('fixture_outside_link', join(first, 'linked', 'junction-denied.txt'), true),
  ] });
  assert.equal(await readFile(belowFirst, 'utf8'), payload);
  assert.equal(await readFile(belowSecond, 'utf8'), 'edited fixture\n');
  await checkMissing(untouched);
  await checkMissing(join(outside, 'junction-denied.txt'));
  const resumed = await run({ label: 'resume-without-root', previous: initial,
    calls: [write('fixture_no_resume_grant', join(first, 'resume-denied.txt'), true)] });
  await checkMissing(join(first, 'resume-denied.txt'));
  const readOnly = await run({ label: 'read-only', roots: [first], preset: 'read-only',
    calls: [write('fixture_read_only', join(first, 'read-only-denied.txt'), true)] });
  await checkMissing(join(first, 'read-only-denied.txt'));
  const literal = await run({ label: 'literal-profile', configRoots: [first],
    calls: [write('fixture_profile_grant', join(first, 'profile-grant.txt'))] });
  assert.equal(await readFile(join(first, 'profile-grant.txt'), 'utf8'), payload);
  const badAlias = await run({ label: 'junction-root', roots: [alias],
    calls: [write('fixture_alias', join(alias, 'alias-denied.txt'), true)] });
  await checkMissing(join(second, 'alias-denied.txt'));
  const missingRoot = await run({ label: 'missing-root', roots: [join(root, 'missing')],
    calls: [write('fixture_missing', join(workspace, 'missing-root-denied.txt'), true)] });
  await checkMissing(join(workspace, 'missing-root-denied.txt'));
  const relativeArg = await run({ label: 'relative-argument', roots: ['relative-fixture'], reject: /--add-dir.*absolute/ });
  const ignoredArg = await run({ label: 'profile-omits-argument', roots: [second], configRoots: [first],
    reject: /--add-dir.*sandbox-policy/i });
  const shellTarget = join(first, 'shell-denied.txt');
  const shell = await run({ label: 'powershell-boundary', roots: [first], calls: [{ id: 'fixture_shell', name: 'pwsh',
    args: { command: `Set-Content -LiteralPath '${shellTarget.replaceAll("'", "''")}' -Value 'fixture' -ErrorAction Stop`,
      description: 'Check the isolated PowerShell file boundary.' } }] });
  await checkMissing(shellTarget);
  const proof = [initial.proof, resumed.proof, readOnly.proof, literal.proof, badAlias.proof, missingRoot.proof,
    relativeArg, ignoredArg, shell.proof];
  if (engine !== 'official') {
    const target = join(first, 'one-time.txt');
    const permitted = write('fixture_once', target);
    Object.assign(permitted.args, { sandbox_permissions: 'workspace-write', justification: 'Write the isolated fixture file once.' });
    const secondCall = join(first, 'once-denied.txt');
    const approved = await run({ label: 'one-time-approval', roots: [first], preset: 'read-only', approve: target,
      calls: [permitted, write('fixture_after_approval', secondCall, true)] });
    assert.equal(await readFile(target, 'utf8'), payload);
    await checkMissing(secondCall);
    proof.push(approved.proof);
  }
  return proof;
}

try {
  const official = await fixtures('official');
  const rust = cli && await fixtures('rust');
  const node = cli && await fixtures('node');
  for (const runs of [official, rust, node].filter(Boolean)) {
    for (const label of ['granted', 'literal-profile']) {
      assert.equal(runs.find(run => run.label === label).directoriesSentToModel, true, label);
    }
    for (const label of ['resume-without-root', 'read-only']) {
      assert.equal(runs.find(run => run.label === label).extraDirectoriesInPolicy, false, label);
    }
  }
  const fileOutcomes = rows => rows.filter(row => row.outcomes && row.label !== 'powershell-boundary' && !row.oneTimeApproval)
    .map(({ label, outcomes }) => ({ label, outcomes }));
  if (cli) {
    assert.deepEqual(fileOutcomes(rust), fileOutcomes(official));
    assert.deepEqual(fileOutcomes(node), fileOutcomes(official));
  }
  const samples = [];
  for (let index = -2; trials && index < trials; index++) {
    const pair = {};
    for (const engine of index % 2 === 0 ? ['official', 'rust'] : ['rust', 'official']) {
      pair[engine] = await fixtures(engine, true);
    }
    assert.deepEqual(pair.rust.outcomes, pair.official.outcomes);
    if (index >= 0) samples.push(pair);
  }
  await writeFile(resolve(report), JSON.stringify({ upstreamVersion: version, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', loopbackOnly: true, official,
    ...(cli && { cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), rust, node }),
    ...(trials && { trials, warmups: 2, samples }),
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  await new Promise(done => server.close(done));
}
