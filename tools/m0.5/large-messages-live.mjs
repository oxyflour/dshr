import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv } from 'node:util';

import { completedTextHistory, withDshHistory, writeHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [install, executable, credentialFile, report] = process.argv.slice(2);
assert.ok(install && executable && credentialFile && report);
const apiKey = parseEnv(await readFile(credentialFile, 'utf8')).DEEPSEEK_API_KEY;
assert.ok(apiKey, 'the supplied environment file has no DEEPSEEK_API_KEY');
const root = await mkdtemp(join(tmpdir(), 'dshr-large-messages-'));
const workspace = join(root, 'workspace');
const sessions = join(root, 'sessions');
await mkdir(workspace);
const id = 'large-messages-live';
const model = 'deepseek-flash';
const endpoint = 'https://api.deepseek.com/anthropic';
const marker = 'DSHR-TRANSPORT-OK';
const history = completedTextHistory(256);
for (const event of history.filter(event => event.type === 'assistant/message')) {
  event.data.message.content[0].text = 'Synthetic history for a Messages upload test. '.repeat(120);
}
const syntheticHistoryBytes = Buffer.byteLength(JSON.stringify(history));
assert.ok(syntheticHistoryBytes > 1024 * 1024);
const cli = resolve(executable);

const started = performance.now();
const { stdout, stderr } = await withDshHistory(install, sessions, 'zstd', async store => {
  await writeHistory(store, id, workspace, history);
  try {
    return await exec(cli, ['run', '--data-dir', sessions, '--workspace', workspace, '--session', id,
      '--model', model, '--reasoning-effort', 'off', '--json', '--', 'Reply with exactly ' + marker + '.'], {
      cwd: workspace, env: { ...process.env, DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: apiKey },
      timeout: 85_000, maxBuffer: 12 * 1024 * 1024,
    });
  } catch (error) {
    const code = String(error.stderr ?? '').match(/HTTP [345][0-9]{2}|TRANSPORT|unhandled|timed out/i)?.[0];
    throw Error('Live HTTPS Messages call failed' + (code ? ' (' + code + ')' : ''));
  }
});
const elapsedMs = performance.now() - started;
assert.ok(!stdout.includes(apiKey) && !stderr.includes(apiKey), 'a credential escaped the transport');
const notices = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
assert.ok(notices.filter(row => row.type === 'text').map(row => row.text).join('').includes(marker),
  'the model did not return the transport marker');
const phasesLine = stderr.split(/\r?\n/).find(line => line.startsWith('DSHR_AGENT_PHASES '));
const phases = phasesLine ? JSON.parse(phasesLine.slice('DSHR_AGENT_PHASES '.length)) : undefined;
const writeDataCalls = phases?.httpWriteBody?.calls;
if (writeDataCalls !== undefined) assert.equal(writeDataCalls, 1, 'the large body did not use WinHttpWriteData');
const usage = await withDshHistory(install, sessions, 'zstd', async store => {
  const reader = await store.open(id, 'read');
  try {
    const { events } = await reader.read();
    assert.equal(events.at(-1).data.reason.kind, 'completed');
    return events.findLast(event => event.type === 'assistant/message').data.usage;
  } finally {
    await reader.close();
  }
});
const proof = { model, endpoint, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  seededTurns: 256, syntheticHistoryBytes, elapsedMs, usage,
  ...(writeDataCalls !== undefined && { writeDataCalls }), originalLogReadback: true };
const encoded = JSON.stringify(proof, null, 2) + '\n';
await writeFile(resolve(report), encoded);
process.stdout.write(encoded);
