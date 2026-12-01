import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [candidateArg, controlArg, report] = process.argv.slice(2);
assert.ok(candidateArg && controlArg && report, 'pass the release candidate, control CLI, and report path');
const [candidate, control] = [resolve(candidateArg), resolve(controlArg)];
const key = process.env.DEEPSEEK_API_KEY;
assert.ok(key, 'set DEEPSEEK_API_KEY in the current environment');
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const session = 'tool-history-live';
const root = mkdtempSync(join(resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir()), 'tool-history-live-'));
const workspace = join(root, 'workspace');
const seed = join(root, 'seed');
mkdirSync(workspace);
const nonce = randomUUID();
const filename = 'deferred-fixture.txt';
writeFileSync(join(workspace, filename), nonce + '\n');

const native = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(native, { Path: '', DSH_HOME: join(root, 'dsh'), DSH_AGENTS_HOME: join(root, 'agents'), DSHR_BENCH_IPC: '1' });

function run(exe, args, useApi = false) {
  const child = spawnSync(exe, args, {
    cwd: workspace,
    env: useApi ? { ...native, DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: key } : native,
    encoding: 'utf8',
    timeout: 65000,
  });
  assert.ifError(child.error);
  if (child.status !== 0) {
    const status = child.stderr.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
    throw new Error(`${args[0]} returned exit ${child.status}; possible HTTP status ${status}`);
  }
  if (child.stderr.includes('DSHR_NODE_IPC ')) throw new Error('unexpected Node worker');
  return child.stdout;
}

const dataArgs = data => ['--data-dir', data, '--session', session];
function turn(exe, data, prompt, tools) {
  return run(exe, ['run', ...dataArgs(data), '--workspace', workspace, '--model', model, '--reasoning-effort', 'off',
    ...tools.flatMap(tool => ['--allow-tool', tool]), '--', prompt], true);
}
const history = (exe, data) => JSON.parse(run(exe, ['history', ...dataArgs(data)])).events;
function firstUsage(events) {
  const usage = events.find(event => event.type === 'assistant/message')?.data.usage;
  assert.ok(usage && Number.isInteger(usage.inputTokens) && Number.isInteger(usage.outputTokens)
    && (usage.cacheReadTokens === undefined || Number.isInteger(usage.cacheReadTokens))
    && (usage.cacheWriteTokens === undefined || Number.isInteger(usage.cacheWriteTokens)),
    'provider usage was not recorded');
  return usage;
}

const prefix = Array.from({ length: 84 }, (_, index) =>
  `Synthetic sample ${index + 1}: the green catalog contains seven labeled boxes on a wooden shelf.`).join('\n');
const primePrompt = `Fixture ${randomUUID()}\nAcknowledge receipt of the synthetic material with READY. Do not call tools.\n${prefix}`;
assert.ok(turn(control, seed, primePrompt, ['working_directory']).includes('READY'), 'the priming turn did not finish');
const primed = history(control, seed);
assert.ok(!primed.some(event => event.type === 'tool/call'), 'the priming turn called a tool');

function probe(exe, label, expectStart) {
  const data = join(root, label);
  cpSync(seed, data, { recursive: true });
  const answer = turn(exe, data, `Use the read tool to read ${filename}. Reply with its verification code exactly.`,
    ['working_directory', 'read']);
  assert.ok(answer.includes(nonce), `${label} did not return the verification code`);
  const events = history(exe, data).slice(primed.length);
  const header = events.find(event => event.type === 'request/header');
  assert.ok(header && (header.data.startsSeries === true) === expectStart, `${label} has an unexpected request series`);
  if (!expectStart) {
    assert.ok(events.some(event => event.type === 'developer/message' && event.data.headerSeq === header.seq),
      'the candidate did not persist the tool activation');
  }
  const reads = events.filter(event => event.type === 'tool/call' && event.data.name === 'read');
  assert.equal(reads.length, 1, `${label} should run read once`);
  assert.ok(events.some(event => event.type === 'tool/result'
    && event.data.message.toolCallId === reads[0].data.callId && !event.data.message.isError
    && event.data.message.content.some(block => block.type === 'text' && block.text.includes(nonce))),
  `${label} did not persist the successful read result`);
  return { firstUsage: firstUsage(events), startsSeries: expectStart, reads: reads.length };
}

const candidateRun = probe(candidate, 'candidate', false);
const controlRun = probe(control, 'control', true);
const sha256 = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const evidence = {
  model, endpoint, cliSha256: sha256(candidate), controlCliSha256: sha256(control),
  fixture: 'one pair using copies of one completed priming turn; candidate runs first',
  primingUsage: firstUsage(primed), candidate: candidateRun, control: controlRun,
  providerVerifiedDeferredRead: true, usesEmptyPath: true, workers: 0,
};
writeFileSync(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
console.log(JSON.stringify(evidence));
