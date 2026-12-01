import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv } from 'node:util';
import { exec, privateShellRoot } from './windows-shell-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';

const [installation, cliArgument, envFile, output] = process.argv.slice(2);
const install = resolve(installation);
const cli = resolve(cliArgument);
const key = parseEnv(await readFile(envFile, 'utf8')).DEEPSEEK_API_KEY;
assert.ok(key, 'DEEPSEEK_API_KEY is missing');
const root = await privateShellRoot(join(tmpdir(), 'dshr-jobs-live-'));
const workspace = join(root, 'workspace');
const data = join(root, 'sessions');
const profile = join(root, 'profile.json');
const patch = join(root, 'patch.yml');
const marker = 'DSHR-JOB-' + randomBytes(9).toString('hex');
await mkdir(workspace);
await writeFile(join(workspace, 'fixture.txt'), marker);
await writeFile(patch, JSON.stringify([
  { id: 'session-title-llm', disabled: true }, { id: 'agent-instructions', disabled: true },
  { id: 'tool-jobs', config: { inlineOutputBytes: 0 } },
  { id: 'session-persistence-jsonl', config: { root: data, compression: 'zstd' } },
]));
await writeFile(profile, JSON.stringify({ dataDir: data, dshInstall: install,
  dshProfile: { name: 'headless', home: join(root, 'home'), patches: [patch] } }));
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata']
    .includes(name.toLowerCase())));
let stdout;
try {
  ({ stdout } = await exec(cli, ['headless', '--profile', profile, '--model', model, '--reasoning-effort', 'off',
    '--permission-mode', 'read-only', '--approval-policy', 'never', '--allow-tool', 'pwsh', '--allow-tool', 'job_output',
    '--json', '--', "This is a tool test. Call pwsh with run_in_background=true and command Get-Content -LiteralPath 'fixture.txt'. Then call job_output with wait=true and the actual job id to read its output. Reply with the marker from that output."],
  { cwd: workspace, env: { ...env, DEEPSEEK_API_KEY: key, DEEPSEEK_BASE_URL: endpoint },
    timeout: 120_000, maxBuffer: 4 * 1024 * 1024 }));
} catch (error) {
  const status = error.stderr?.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
  throw new Error(`Live CLI failed (exit ${error.code ?? 'unknown'}, possible HTTP status ${status})`);
}
const final = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line)).at(-1);
assert.equal(final.type, 'final');
assert.equal(final.reason.kind, 'completed');
const events = await withDshHistory(install, data, 'zstd', async store => {
  const handle = await store.open(final.sessionId, 'read');
  try { return (await handle.read()).events; } finally { await handle.close(); }
});
const calls = events.filter(event => event.type === 'tool/call');
const collected = calls.filter(event => event.data.name === 'job_output')
  .map(call => events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === call.data.callId));
assert.ok(collected.some(result => result && !result.data.message.isError
  && result.data.message.content.some(block => block.type === 'text' && block.text.includes(marker))),
  'the model did not collect the marker with job_output');
assert.ok(final.text.includes(marker), 'the model response omitted the marker');
const lifecycle = events.filter(event => event.type === 'job/registered' || event.type === 'job/settled');
assert.deepEqual(lifecycle.map(event => event.type), ['job/registered', 'job/settled']);
assert.equal(lifecycle[1].data.status, 'completed');
await writeFile(output, JSON.stringify({
  model, endpoint, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  called: calls.map(event => event.data.name), collectedMarker: true, returnedMarker: true, originalLogReadback: true,
  lifecycle: lifecycle.map(event => event.type), terminalStatus: 'completed',
}, null, 2) + '\n');
