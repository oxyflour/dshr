import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseEnv } from 'node:util';

const [installArg, cliArg, report, mode = 'original', credentialFile] = process.argv.slice(2);
assert.ok(installArg && cliArg && report && ['original', 'native', 'tool', 'files'].includes(mode));
const install = resolve(installArg);
const cli = resolve(cliArg);
const require = createRequire(join(install, 'package.json'));
assert.equal(require('@deepseek-ai/dsh/package.json').version, '0.2.2-rc.5');
const key = credentialFile ? parseEnv(await readFile(credentialFile, 'utf8')).DEEPSEEK_API_KEY : process.env.DEEPSEEK_API_KEY;
assert.ok(key, 'set DEEPSEEK_API_KEY in the current environment');
const endpoint = 'https://api.deepseek.com/anthropic';
const model = 'deepseek-flash';
const root = await mkdtemp(join(resolve(process.env.DSHR_BENCH_ROOT ?? tmpdir()), 'native-images-live-'));
const workspace = join(root, 'workspace');
const data = join(root, 'data');
const image = join(workspace, 'fixture.png');
await mkdir(workspace);
await require('sharp')({ create: { width: 96, height: 96, channels: 3, background: '#ef1515' } })
  .png().toFile(image);

const platform = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
const env = { ...platform, Path: process.env.Path ?? process.env.PATH ?? '',
  DSH_HOME: join(root, 'home'), DSH_AGENTS_HOME: join(root, 'agents'), DSHR_BENCH_IPC: '1' };
const session = ['--data-dir', data, '--session', 'images-live'];
function invoke(args, original = false, live = true) {
  const child = spawnSync(cli, args, { cwd: workspace,
    env: { ...env, ...(original ? {} : { Path: '' }), ...(live && { DEEPSEEK_BASE_URL: endpoint, DEEPSEEK_API_KEY: key }) },
    encoding: 'utf8', timeout: 80000, maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(child.error);
  if (child.status !== 0) {
    const status = child.stderr.match(/\b(?:400|401|403|404|429|50[0234])\b/)?.[0] ?? 'unknown';
    throw new Error(`${args[0]} returned exit ${child.status}; possible HTTP status ${status}`);
  }
  const workers = child.stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
  assert.equal(workers, original ? 1 : 0);
  return child.stdout;
}
const flags = ['run', ...session, '--workspace', workspace, '--model', model, '--reasoning-effort', 'off',
  ...(mode === 'files' ? ['--image-transport', 'files'] : [])];
const original = mode === 'original';
const tool = mode === 'tool';
const help = spawnSync(cli, ['--help'], { encoding: 'utf8', timeout: 10000 });
assert.equal(help.status, 0, help.stderr);
const selectIngest = help.stdout.includes('--image-ingest') ? ['--image-ingest', original ? 'dsh' : 'rust'] : [];
assert.ok(original || selectIngest.length);
const created = invoke([...flags, ...(original ? ['--dsh-install', install] : []), ...selectIngest,
  ...(tool ? ['--allow-tool', 'read_image'] : ['--attach-image', image]),
  '--image-projection', original ? 'dsh' : 'rust', '--', tool
    ? 'Call read_image on fixture.png now, and then reply exactly READY without describing it.'
    : 'This image will be used in a follow-up. For now, reply exactly READY without describing it.'], original);
assert.match(created.trim(), tool ? /^READY[.!]?$/ : /^READY$/);
const before = JSON.parse(invoke(['history', ...session], false, false)).events;
const index = async () => {
  try { return JSON.parse(await readFile(join(env.DSH_HOME, 'llm-deepseek', 'files-v3.json'), 'utf8')); }
  catch (error) { if (error.code === 'ENOENT') return null; throw error; }
};
const beforeFiles = mode === 'files' ? await index() : null;
const attached = before.flatMap(event => tool
  ? event.type === 'tool/result' && !event.data.message.isError ? event.data.message.content : []
  : event.data.content ?? []).find(block => block.type === 'image');
if (tool) assert.ok(before.some(event => event.type === 'tool/call' && event.data.name === 'read_image'));
assert.ok(attached);
if (!original) assert.equal(attached.attachment.attachmentId, 'sha256:' + createHash('sha256').update(await readFile(image)).digest('hex'));
const resumed = invoke([...flags, '--image-projection', 'rust', '--',
  'What is the color of the image from the previous turn? Answer exactly one word, RED or BLUE.']);
assert.equal(resumed.trim().toUpperCase(), 'RED');
const after = JSON.parse(invoke(['history', ...session], false, false)).events;
assert.deepEqual(after.slice(0, before.length), before);
assert.equal(after.at(-1).data.reason.kind, 'completed');
const usage = after.slice(before.length).find(event => event.type === 'assistant/message').data.usage;
assert.ok(usage.inputTokens > 0 && usage.outputTokens > 0);
const afterFiles = mode === 'files' ? await index() : null;
if (beforeFiles) {
  assert.equal(beforeFiles.formatVersion, 3);
  assert.equal(beforeFiles.records.length, 1);
  assert.equal(beforeFiles.records[0].attachmentId, attached.attachment.attachmentId);
  assert.deepEqual(afterFiles, beforeFiles);
}
const evidence = { model, endpoint, cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'),
  ...(original ? { uploadedUsingOriginalStore: true } : { uploadedWithEmptyPathAndNoInstallation: true, sourceDigestPreserved: true }),
  ...(tool && { imageCameFromToolResult: true }),
  ...(mode === 'files' && { filesCacheWrittenAndReused: Boolean(beforeFiles),
    ...(afterFiles && { cachedFileMappings: afterFiles.records.length }) }),
  resumedWithEmptyPathAndNoInstallation: true, providerDescribedStoredImage: true,
  durableHistoryPreserved: true, usage, workers: 0 };
const output = JSON.stringify(evidence, null, 2) + '\n';
await writeFile(resolve(report), output);
process.stdout.write(output);
