import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join, resolve } from 'node:path';
import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';

const [installArg, dshrArg] = process.argv.slice(2);
assert.ok(installArg && dshrArg, 'pass the locked DSH npm installation and candidate dshr.exe');
const install = resolve(installArg);
const candidate = resolve(dshrArg);
const stock = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const baseline = JSON.parse(readFileSync(resolve('docs/progress/evidence/m0.1/baseline.json')));
const packages = Object.fromEntries(['dsh', 'dsh-headless', 'dsh-base'].map(name => {
  const version = JSON.parse(readFileSync(join(install, 'node_modules/@deepseek-ai', name, 'package.json'))).version;
  assert.equal(version, baseline.npmPackages['@deepseek-ai/' + name].version);
  return [name, version];
}));
const root = mkdtempSync(resolve('target/headless-profile-entry-'));
const standalone = join(root, 'standalone-cli');
mkdirSync(standalone);
const dshr = join(standalone, 'dshr.exe');
copyFileSync(candidate, dshr);
assert.deepEqual(readdirSync(standalone), ['dshr.exe']);
const workspace = join(root, 'workspace');
mkdirSync(workspace);
const homes = { dsh: join(root, 'dsh'), dshr: join(root, 'dshr') };
const userHomes = { dsh: join(root, 'dsh-user'), dshr: join(root, 'dshr-user') };
for (const home of [...Object.values(homes), join(userHomes.dsh, '.dsh'), join(userHomes.dshr, '.dshr')]) {
  mkdirSync(home, { recursive: true });
  // Keep background title generation out of the single-turn model fixture.
  writeFileSync(join(home, 'cordis.patch.yml'), JSON.stringify([{ id: 'session-title-llm', disabled: true }]));
}
const inherited = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  /^(path|systemroot|windir|comspec|temp|tmp|programdata)$/i.test(key)));
const answer = chunks.join('');
const requests = [];
const serverErrors = [];
let expectedTask;
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.url, '/v1/messages');
    assert.equal(request.headers['x-api-key'], fixtureKey);
    request.setEncoding('utf8');
    let body = '';
    for await (const chunk of request) body += chunk;
    const input = JSON.parse(body);
    assert.ok(expectedTask, 'an invocation unexpectedly contacted the model');
    const userText = input.messages.filter(message => message.role === 'user')
      .flatMap(message => message.content).filter(block => block.type === 'text').map(block => block.text);
    assert.ok(userText.some(text => text.includes(expectedTask)), JSON.stringify({ expectedTask, userText }));
    const stream = messagesAnswer(input, 'text', workspace, false, JSON.stringify(expectedTask).slice(1, -1));
    requests.push(expectedTask);
    response.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(stream);
  } catch (error) {
    serverErrors.push(String(error));
    if (!response.headersSent) response.writeHead(400);
    response.end('Fixture not accepted');
  }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');

const runs = [];
async function run(product, args, stdin = '', home = homes[product]) {
  const original = product === 'dsh';
  const child = spawn(original ? process.execPath : dshr, original ? [stock, ...args] : args, {
    cwd: workspace, windowsHide: true, timeout: 50_000, stdio: ['pipe', 'pipe', 'pipe'],
    env: { ...inherited, USERPROFILE: userHomes[product], LOCALAPPDATA: join(userHomes[product], 'AppData/Local'),
      APPDATA: join(userHomes[product], 'AppData/Roaming'), ...(home === null ? {} : { DSH_HOME: home }),
      DSH_AGENTS_HOME: join(root, 'agents'),
      DSH_TELEMETRY_DISABLED: '1', DEEPSEEK_API_KEY: fixtureKey, DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}` },
  });
  const closed = once(child, 'close');
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  child.stdin.on('error', error => { if (error.code !== 'EPIPE') serverErrors.push(String(error)); });
  child.stdin.end(stdin);
  const [code, signal] = await closed;
  const output = { product, args, code, signal, stdout, stderr };
  runs.push(output);
  assert.equal(signal, null, JSON.stringify(output));
  assert.deepEqual(serverErrors, []);
  return output;
}

const cases = [];
const plain = stdout => stdout.replaceAll('\r\n', '\n');
const events = result => plain(result.stdout).split('\n').filter(Boolean).map(line => JSON.parse(line));
const normalizeText = text => plain(text).replaceAll('dshr --profile', 'dsh --profile').replace(/^dshr:/gm, 'dsh:')
  .replace('managed exclusively by the desktop application', 'managed exclusively by the Electron application');
const normalizeEvents = result => {
  const rows = events(result);
  const sessionId = rows[0].sessionId;
  return rows.map(row => ({ ...row, ...(row.sessionId && row.sessionId === sessionId && { sessionId: '<same-session>' }),
    ...(row.message && { message: normalizeText(row.message) }) }));
};

async function pair(label, args, expectedExit, output, { stdin = '', task, home = homes.dshr, stockHome = homes.dsh } = {}) {
  const before = requests.length;
  expectedTask = task;
  const [original, candidate] = await Promise.all([run('dsh', args, stdin, stockHome), run('dshr', args, stdin, home)]);
  for (const result of [original, candidate]) assert.equal(result.code, expectedExit, JSON.stringify(result));
  assert.deepEqual(requests.slice(before), task === undefined ? [] : [task, task], label);
  if (output === 'json') assert.deepEqual(normalizeEvents(candidate), normalizeEvents(original), label);
  else assert.equal(plain(candidate.stdout), plain(original.stdout), label);
  assert.equal(normalizeText(candidate.stderr), normalizeText(original.stderr), label);
  cases.push({ label, args, stockExit: original.code, dshrExit: candidate.code, output,
    stdout: output === 'json' ? normalizeEvents(candidate) : plain(candidate.stdout), stderr: normalizeText(candidate.stderr) });
  return { original, candidate };
}

try {
  const entry = ['--profile', 'headless'];
  const task = 'Return the fixture acknowledgement. 中文';
  await pair('plain', [...entry, 'Return', 'the fixture acknowledgement. 中文'], 0, 'text', { task });
  await pair('default-home', [...entry, task], 0, 'text', { task, home: null, stockHome: null });
  assert.ok(existsSync(join(userHomes.dsh, '.dsh/sessions')));
  assert.ok(existsSync(join(userHomes.dshr, '.dshr/sessions')));
  assert.ok(!existsSync(join(userHomes.dshr, '.dsh/sessions')));
  const initial = await pair('json-after-task', ['--profile=headless', task, '--json'], 0, 'json', { task });
  assert.equal(events(initial.candidate).at(-1).text, answer);
  await pair('explicit-stdin', [...entry, '--json', '-'], 0, 'json', { stdin: task, task });
  await pair('implicit-stdin', [...entry], 0, 'text', { stdin: task, task });
  const literal = '--literal-task';
  await pair('literal-after-separator', [...entry, '--json', '--', literal], 0, 'json', { task: literal });
  const renderer = '--type=renderer';
  await pair('literal-cef-type', [...entry, '--json', '--', renderer], 0, 'json', { task: renderer });
  await pair('explicit-permissions', [...entry, '--permission-mode=read-only', task, '--approval-policy', 'never', '--json'], 0,
    'json', { task });

  const id = events(initial.original)[0].sessionId;
  const resumeHome = join(root, 'copied-home');
  mkdirSync(resumeHome);
  cpSync(join(homes.dsh, 'sessions'), join(resumeHome, 'sessions'), { recursive: true });
  const resumedTask = 'Continue the same fixture session.';
  const resumed = await pair('resume-locked-session', [...entry, '--json', `--session-id=${id}`, resumedTask], 0, 'json',
    { task: resumedTask, home: resumeHome });
  assert.ok(events(resumed.candidate).some(row => row.phase === 'turn_start' && row.turn === 2));
  assert.equal(events(resumed.candidate)[0].sessionId, id);

  await pair('unknown-session', [...entry, '--json', '--session-id=missing', task], 1, 'json');
  await pair('missing-value', [...entry, '--json', '--session-id'], 1, 'json');
  await pair('unknown-option', [...entry, '--json', '--unknown'], 1, 'json');
  await pair('unknown-option-text', [...entry, '--unknown'], 1, 'text');
  await pair('invalid-add-dir', [...entry, '--json', '--add-dir', 'relative'], 1, 'json');
  await pair('invalid-stdin-position', [...entry, '--json', '-', 'extra'], 1, 'json');
  await pair('stdin-required', [...entry, '--json'], 1, 'json');
  const reserved = await run('dsh', ['--profile', 'desktop']);
  assert.equal(reserved.code, 1, reserved.stderr);
  assert.match(reserved.stderr, /managed exclusively by the Electron application/);
  const desktopHelp = await run('dshr', ['--profile=DESKTOP', '--help']);
  assert.equal(desktopHelp.code, 0, desktopHelp.stderr);
  assert.match(desktopHelp.stdout, /Usage: dshr --profile desktop/);
  const help = await run('dshr', [...entry, '--help']);
  assert.equal(help.code, 0, help.stderr);
  assert.match(help.stdout, /Usage: dshr --profile headless/);

  const profile = join(root, 'legacy.json');
  writeFileSync(profile, JSON.stringify({ dataDir: 'legacy-sessions' }));
  expectedTask = task;
  const legacy = await run('dshr', ['headless', '--profile', profile, '--json', task]);
  assert.equal(legacy.code, 0, legacy.stderr);
  assert.equal(events(legacy).at(-1).text, answer);
  const script = join(root, 'script.json');
  writeFileSync(script, JSON.stringify([{ text: [answer] }]));
  const legacyRun = await run('dshr', ['run', '--profile', profile, '--session', 'legacy-run', '--script', script, '--', task]);
  assert.equal(legacyRun.code, 0, legacyRun.stderr);
  const history = await run('dshr', ['history', '--profile', profile, '--session', 'legacy-run']);
  assert.equal(history.code, 0, history.stderr);
  assert.equal(JSON.parse(history.stdout).events.at(-1).type, 'turn/end');

  const patch = join(root, 'sessions.patch.yml');
  const patchRoot = join(root, 'patched-sessions');
  writeFileSync(patch, JSON.stringify([{ id: 'session-persistence-jsonl', config: { root: patchRoot, compression: 'none' } }]));
  const configured = await run('dshr', [...entry, '--patch', patch, '--dsh-install', install, '--json', task]);
  assert.equal(configured.code, 0, configured.stderr);
  assert.equal(events(configured).at(-1).text, answer);
  const patchedId = events(configured)[0].sessionId;
  const located = await run('dshr', ['stat', '--data-dir', patchRoot, '--session', patchedId]);
  assert.equal(located.code, 0, located.stderr);
  assert.match(JSON.parse(located.stdout).location.path, /\.jsonl$/);
  cases.push({ label: 'named-profile-storage-overlay', dshrExit: configured.code, sessionLog: 'jsonl' });
  cases.push({ label: 'legacy-json-file', headlessExit: legacy.code, runExit: legacyRun.code, historyExit: history.code });
  assert.deepEqual(serverErrors, []);
} finally {
  server.close();
  const report = join(root, 'report.json');
  writeFileSync(report, JSON.stringify({
    upstreamTag: baseline.tag, upstreamCommit: baseline.tagCommit, packages, node: process.version,
    cliSha256: createHash('sha256').update(readFileSync(dshr)).digest('hex'),
    standaloneFiles: readdirSync(standalone), cases, runs, serverErrors,
  }, null, 2) + '\n');
  console.log(report);
}
