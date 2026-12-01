import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const [cliArg, report, mode = 'run'] = process.argv.slice(2);
assert.ok(cliArg && report, 'pass the packaged CLI and report path');
assert.ok(['run', 'headless'].includes(mode));
const cli = resolve(cliArg);
const key = process.env.DEEPSEEK_API_KEY;
assert.ok(key, 'set DEEPSEEK_API_KEY in the current environment');
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const root = await mkdtemp(join(resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir()), 'native-skills-live-'));
const workspace = join(root, 'workspace');
const data = join(root, 'data');
const skill = 'verify-native-skill';
const directory = join(workspace, '.dsh', 'skills', skill);
const marker = 'DSHR-SKILL-' + randomBytes(8).toString('hex').toUpperCase();
await mkdir(directory, { recursive: true });
await writeFile(join(workspace, '.git'), 'project fixture');
await writeFile(join(directory, 'SKILL.md'), `---\nname: ${skill}\ndescription: Provides a verification marker.\n---\nReply with this verification marker: ${marker}\n`);

const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { Path: '', DSHR_BENCH_IPC: '1', DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents') });
function invoke(args, live = false) {
  const child = spawnSync(cli, args, { cwd: workspace,
    env: live ? { ...env, DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: key } : env,
    encoding: 'utf8', timeout: 80000, maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(child.error);
  if (child.status !== 0) {
    const status = child.stderr.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
    throw new Error(`${args[0]} returned exit ${child.status}; possible HTTP status ${status}`);
  }
  if (child.stderr.includes('DSHR_NODE_IPC ')) throw new Error('unexpected Node worker');
  return child.stdout;
}

const command = mode === 'headless'
  ? ['headless', '--data-dir', data, '--json']
  : ['run', '--data-dir', data, '--session', 'skills-live'];
const stdout = invoke([...command, '--workspace', workspace, '--model', model, '--reasoning-effort', 'off',
  '--allow-tool', 'skill', '--', `Use the skill tool to load ${skill}. Then reply only with the verification marker from its instructions.`], true);
let id = 'skills-live';
let records;
if (mode === 'headless') {
  records = stdout.trimEnd().split('\n').map(line => JSON.parse(line));
  assert.equal(records[0].type, 'session');
  id = records[0].sessionId;
  assert.equal(records.at(-1).type, 'final');
  assert.equal(records.at(-1).sessionId, id);
  assert.equal(records.at(-1).reason.kind, 'completed');
}
assert.ok((records?.at(-1).text ?? stdout).includes(marker), 'the model response omitted the verification marker');
const { events } = JSON.parse(invoke(['history', '--data-dir', data, '--session', id]));
const catalog = events.find(event => event.data.source?.kind === 'skill-catalog');
assert.deepEqual(catalog.data.source.entries, [{ name: skill, description: 'Provides a verification marker.' }]);
const call = events.find(event => event.type === 'tool/call' && event.data.name === 'skill');
assert.ok(call);
const result = events.find(event => event.type === 'tool/result' && event.data.message.toolCallId === call.data.callId);
assert.equal(result.data.message.isError, false);
assert.ok(result.data.message.content[0].text.includes(marker));
assert.equal(events.at(-1).data.reason.kind, 'completed');
if (records) {
  const projected = records.find(record => record.type === 'tool_result' && record.callId === call.data.callId);
  assert.equal(projected.status, 'completed');
  assert.ok(projected.result.includes(marker));
  assert.deepEqual(records.at(-1).reason, events.at(-1).data.reason);
}
const evidence = { model, endpoint, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  usedNativeSkill: true, durableCatalogAndToolResult: true, returnedMarkerFromSkillBody: true, workers: 0,
  ranWithoutDshInstall: true, ...(records && { headlessJsonMatchesDurableEvents: true }) };
const output = JSON.stringify(evidence, null, 2) + '\n';
await writeFile(resolve(report), output);
console.log(output);
