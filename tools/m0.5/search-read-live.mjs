import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv } from 'node:util';

const [installArg, exeArg, envFile, report] = process.argv.slice(2);
assert.ok(installArg && exeArg && envFile, 'pass DSH install, dshr executable and the DeepSeek env file');
const install = resolve(installArg);
const exe = resolve(exeArg);
const key = parseEnv(readFileSync(envFile, 'utf8')).DEEPSEEK_API_KEY;
assert.ok(key, 'DEEPSEEK_API_KEY is missing in the supplied file');
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const temp = resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir());
mkdirSync(temp, { recursive: true });
const root = mkdtempSync(join(temp, 'dshr-search-read-live-'));
const workspace = join(root, 'workspace');
const otherDirectory = join(root, 'resume-from-here');
const data = join(root, 'sessions');
mkdirSync(workspace);
mkdirSync(otherDirectory);
const name = 'fixture-' + randomUUID().slice(0, 8) + '.txt';
const value = 'm0-' + randomUUID();
writeFileSync(join(workspace, name), 'Synthetic test file\nWORKFLOW_ROW lookup label\nWORKFLOW_VALUE ' + value + '\n');

const base = ['--data-dir', data, '--session', 'search-read-live', '--dsh-install', install];
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
Object.assign(env, { DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents') });
const redact = text => text.replaceAll(key, '<redacted>').slice(-4000);
function invoke(args, cwd, live = false) {
  const started = performance.now();
  const result = spawnSync(exe, args, { cwd,
    env: live ? { ...env, DEEPSEEK_API_KEY: key, DEEPSEEK_BASE_URL: endpoint } : env,
    encoding: 'utf8', timeout: 95_000, maxBuffer: 16 * 1024 * 1024 });
  if (result.error) throw Error(redact(String(result.error)));
  assert.equal(result.status, 0, redact(result.stderr + '\n' + result.stdout));
  return { content: result.stdout, ms: performance.now() - started };
}
function run(prompt, cwd, args = []) {
  const { content, ms } = invoke(['run', ...base, ...args, '--model', model, '--json', '--', prompt], cwd, true);
  const notifications = content.trim().split('\n').map(line => JSON.parse(line));
  const events = notifications.flatMap(row => row.event ? [row.event] : []);
  const messages = events.filter(event => event.type === 'assistant/message');
  const reply = messages.at(-1)?.data.message.content.filter(block => block.type === 'text').map(block => block.text).join('').trim();
  return { events, reply, ms, usage: messages.map(event => event.data.usage).filter(Boolean) };
}

const initial = run(
  'This is a synthetic tool test. First call grep to search the current workspace for WORKFLOW_ROW. ' +
  'Then call read on the filename returned by grep, with offset 3 and limit 1. ' +
  'Your final answer must contain only the value after WORKFLOW_VALUE from that read result. Do not guess it.',
  workspace, ['--workspace', workspace, '--allow-tool', 'grep', '--allow-tool', 'read'],
);
const followUp = run(
  'Return only the exact WORKFLOW_VALUE from the previous turn. Use the conversation history and do not call tools.',
  otherDirectory,
);
assert.equal(initial.reply, value);
assert.equal(followUp.reply, value);
const calls = initial.events.filter(event => event.type === 'tool/call');
const results = initial.events.filter(event => event.type === 'tool/result');
assert.deepEqual(calls.map(event => event.data.name), ['grep', 'read']);
assert.equal(results.length, 2);
assert.ok(results.every(event => event.data.message.isError === false));
assert.ok(results[0].seq < calls[1].seq);
assert.equal(results[0].data.meta.files[0].path, name);
assert.equal(results[1].data.meta.lines[0].text, 'WORKFLOW_VALUE ' + value);
assert.equal(followUp.events[0].data.turn, 2);
assert.ok(!followUp.events.some(event => event.type === 'tool/call'));

const history = JSON.parse(invoke(['history', ...base, '--persistence', 'dsh'], otherDirectory).content);
assert.equal(history.header.cwd, workspace);
assert.deepEqual(history.events, [...initial.events, ...followUp.events]);
const output = JSON.stringify({
  upstreamVersion: '0.2.2-rc.5', upstreamTag: 'dsh-v0.2.2-rc.5',
  upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb',
  cliSha256: createHash('sha256').update(readFileSync(exe)).digest('hex'),
  platform: process.platform, arch: process.arch, node: process.version, endpoint, model,
  scope: 'one synthetic workspace, actual DeepSeek API, two separate CLI processes',
  queries: calls.map(event => event.data.name),
  exactValueFromFile: true, returnedFromHistoryAfterRestart: true, resumedFromDifferentDirectory: true,
  originalPersistenceReadBack: true, logicalEvents: history.events.length,
  initial: { ms: initial.ms, usage: initial.usage },
  resumed: { ms: followUp.ms, usage: followUp.usage },
}, null, 2) + '\n';
if (report) writeFileSync(resolve(report), output);
process.stdout.write(output);
