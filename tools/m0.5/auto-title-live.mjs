import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv } from 'node:util';

const [installation, executable, credentialFile, report] = process.argv.slice(2);
assert.ok(installation && executable && credentialFile && report);
const cli = resolve(executable);
const key = parseEnv(await readFile(credentialFile, 'utf8')).DEEPSEEK_API_KEY;
assert.ok(key, 'DEEPSEEK_API_KEY is missing in the supplied file');
const endpoint = 'https://api.deepseek.com/anthropic';
const root = await mkdtemp(join(process.env.DSHR_BENCH_ROOT ?? tmpdir(), 'dshr-auto-title-live-'));
const workspace = join(root, 'workspace');
const dataDir = join(root, 'sessions');
const profile = join(root, 'profile.json');
await mkdir(workspace);
await writeFile(profile, JSON.stringify({ dataDir, dshInstall: resolve(installation),
  dshProfile: { name: 'headless', home: join(root, 'home') } }));

function run(args) {
  const child = spawnSync(cli, args, { cwd: workspace, encoding: 'utf8', timeout: 90_000,
    env: { ...process.env, DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'),
      DSH_TELEMETRY_MODE: 'DISABLED', DEEPSEEK_API_KEY: key, DEEPSEEK_BASE_URL: endpoint } });
  assert.ifError(child.error);
  assert.equal(child.status, 0, child.stderr.split(key).join('[redacted]'));
  assert.ok(!child.stdout.includes(key) && !child.stderr.includes(key));
  return child.stdout;
}

const model = 'deepseek-flash';
const marker = 'synthetic-title-fixture';
const output = run(['headless', '--profile', profile, '--model', model, '--reasoning-effort', 'low', '--json', '--',
  `Start your answer with ${marker}, then explain in three short bullet points how to name a test function.`]);
const rows = output.trim().split(/\r?\n/).map(line => JSON.parse(line));
assert.equal(rows.at(-1).reason.kind, 'completed');
assert.ok(rows.at(-1).text.includes(marker));
const id = rows[0].sessionId;
const history = () => JSON.parse(run(['history', '--data-dir', dataDir, '--session', id]));
const before = history();
const providerTitle = events => events.findLast(event => event.type === 'session/title'
  && event.data.source.kind === 'provider');
const automatic = Boolean(providerTitle(before.events));
let after = before;
if (!automatic) {
  run(['title', '--profile', profile, '--session', id, '--refresh']);
  after = history();
  assert.deepEqual(after.events.slice(0, before.events.length), before.events);
}
const title = providerTitle(after.events);
assert.ok(title?.data.title);
assert.equal(title.data.source.provider, 'session-title-first-prompt-llm');
assert.deepEqual(title.data.source.model, { provider: 'deepseek-official', model });
assert.ok(after.events.some(event => event.type === 'session/title-llm-request'
  && JSON.stringify(event.data.messageSeqs) === JSON.stringify(title.data.messageSeqs)));
const evidence = { model, endpoint, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  automatic, explicitRefreshUsed: !automatic, mainCompleted: true, sameSession: true, durableAuditAndProviderTitle: true };
await writeFile(resolve(report), JSON.stringify(evidence, null, 2) + '\n');
console.log(JSON.stringify(evidence));
