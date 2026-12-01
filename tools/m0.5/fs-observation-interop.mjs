import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rename, rmdir, stat, unlink, utimes, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { release, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { chunks, fixtureKey, messagesAnswer } from '../m0.2/dsh-messages-fixture.mjs';
import { withDshHistory } from './session-history-fixture.mjs';
import { exec } from './windows-shell-fixture.mjs';

const [installation, executable, report] = process.argv.slice(2);
assert.ok(installation && executable && report);
const install = resolve(installation), cli = resolve(executable);
const upstreamVersion = '0.2.2-rc.5';
const require = createRequire(join(install, 'package.json'));
for (const name of ['dsh', 'dsh-tool-fs', 'dsh-fs-observation-policy']) {
  assert.equal(require(`@deepseek-ai/${name}/package.json`).version, upstreamVersion);
}
const stockCli = join(install, 'node_modules/@deepseek-ai/dsh/lib/bin.js');
const root = await mkdtemp(join(tmpdir(), 'dshr-observation-'));
const read = (file_path, code = null) => ({ name: 'read', args: { file_path }, code });
const write = (file_path, content, code = null) => ({ name: 'write', args: { file_path, content }, code });
const edit = (file_path, old_string, new_string, code = null) => ({ name: 'edit', args: { file_path, old_string, new_string }, code });
const labels = { unread: 'FS_NOT_OBSERVED', stale: 'FS_STALE_VERSION', missing: 'FS_NOT_FOUND' };
const target = 'observed.txt';
const missing = 'nested/missing.txt';
const vanished = 'vanishing/old.txt';
const sameInode = async workspace => {
  const file = join(workspace, target);
  const before = await stat(file, { bigint: true });
  await writeFile(file, 'external beta\n');
  await utimes(file, new Date(Number(before.atimeMs)), new Date(Number(before.mtimeMs)));
  const after = await stat(file, { bigint: true });
  assert.equal(after.ino, before.ino);
  assert.equal(after.size, before.size);
  assert.equal(after.mtimeNs, before.mtimeNs);
  assert.notEqual(after.ctimeNs, before.ctimeNs);
};
const createCompeting = workspace => writeFile(join(workspace, 'race.txt'), 'outside agent write\n', { flag: 'wx' });
const removeObserved = async workspace => {
  const path = join(workspace, vanished);
  await unlink(path);
  await rmdir(join(workspace, 'vanishing'));
};
const replaceObserved = async workspace => {
  const path = join(workspace, 'swapped.txt');
  const replacement = join(workspace, 'replacement.txt');
  await writeFile(replacement, 'outside replacement\n');
  await rename(replacement, path);
};
const stages = [
  write(target, 'blocked', labels.unread), edit(target, 'alfa', 'blocked', labels.unread), read(target),
  { ...write(target, 'blocked', labels.stale), before: sameInode }, edit(target, 'beta', 'blocked', labels.stale),
  read(target), edit('./observed.txt', 'beta', 'one'), edit(target, 'one', 'two'),
  read(missing, labels.missing), edit(missing, 'absent', 'blocked', labels.missing),
  write(missing, 'new file\n'), write(missing, 'new version\n'),
  read('race.txt', labels.missing), { ...write('race.txt', 'blocked', labels.unread), before: createCompeting },
  read(vanished), { ...write(vanished, 'blocked', labels.stale), before: removeObserved },
  read('swapped.txt'), { ...edit('swapped.txt', 'old', 'blocked', labels.stale), before: replaceObserved },
  read(target),
];
const continued = [edit(target, 'two', 'blocked', labels.unread), read(target), edit(target, 'two', 'three')];
const prompt = 'Run the controlled filesystem fixture.';
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  ['path', 'systemroot', 'windir', 'comspec', 'temp', 'tmp', 'userprofile', 'localappdata', 'programdata'].includes(name.toLowerCase())));
Object.assign(env, { DEEPSEEK_API_KEY: fixtureKey, DSH_TELEMETRY_MODE: 'DISABLED', DSHR_BENCH_IPC: '1' });
let active;
const server = createServer(async (req, res) => {
  try {
    assert.ok(active);
    assert.equal(req.url, '/v1/messages');
    assert.equal(req.headers['x-api-key'], fixtureKey);
    const payload = [];
    for await (const chunk of req) payload.push(chunk);
    const input = JSON.parse(Buffer.concat(payload));
    assert.equal(input.model, active.model);
    const index = active.requests++;
    const previous = active.steps[index - 1];
    const results = input.messages.flatMap(message => message.content).filter(block => block.type === 'tool_result');
    if (previous) {
      const settled = results.find(block => block.tool_use_id === previous.id);
      assert.equal(Boolean(settled?.is_error), previous.code !== null, previous.id);
      assert.ok(settled, previous.id);
    }
    const step = active.steps[index];
    if (step?.before) await step.before(active.workspace);
    const withoutResults = { ...input, messages: input.messages.map(message => ({ ...message,
      content: message.content.filter(block => block.type !== 'tool_result'),
    })) };
    const answer = messagesAnswer(withoutResults, step ? [step] : 'text', active.workspace, false, prompt);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' }).end(answer);
  } catch (error) {
    if (active) active.failure = error;
    res.writeHead(400).end();
  }
}).listen(0, '127.0.0.1');
await once(server, 'listening');
env.DEEPSEEK_BASE_URL = 'http://127.0.0.1:' + server.address().port;

function normalizedToolResult(record, workspace) {
  const { data } = record;
  const shaped = { text: data.message.content.map(block => block.text).join('\n'), code: data.error?.code ?? null,
    errorName: data.error?.name ?? null, meta: data.meta ?? null };
  return JSON.parse(JSON.stringify(shaped, (_, value) => typeof value === 'string' ? value.replaceAll(workspace, '<workspace>') : value));
}

async function exercise(label, original = false, flags = [], image = false) {
  const home = join(root, label, 'home'), workspace = join(root, label, 'workspace');
  const sessions = join(root, label, 'sessions');
  await mkdir(join(workspace, 'vanishing'), { recursive: true });
  await writeFile(join(workspace, vanished), 'existing before deletion\n');
  await writeFile(join(workspace, 'swapped.txt'), 'old inode\n');
  // The in-place writer changes content without changing the byte length or inode.
  await writeFile(join(workspace, target), 'external alfa\n');
  const baselineTime = new Date('2026-01-01T00:00:00.000Z');
  await utimes(join(workspace, target), baselineTime, baselineTime);
  const model = image ? 'deepseek-flash' : 'deepseek-v4-pro';
  if (image) {
    const picture = await require('sharp')({ create: { width: 5, height: 5, channels: 3, background: '#4a6b99' } })
      .png().toBuffer();
    await writeFile(join(workspace, 'observed.png'), picture);
  }
  const patch = join(root, label, 'patch.yml'), profile = join(root, label, 'profile.json');
  await writeFile(patch, JSON.stringify([
    { id: 'session-persistence-jsonl', config: { root: sessions, compression: 'zstd' } },
    { id: 'fs-observation-policy', disabled: false },
    { id: 'agent-default-model', config: { provider: 'deepseek-official', model } },
    { id: 'agent-instructions', disabled: true }, { id: 'session-title-llm', disabled: true },
    { id: 'llm-deepseek', config: { thinking: 'disabled', reasoningEffort: 'off' } },
    { id: 'llm-retry', disabled: true }, { id: 'session-log-deepseek', disabled: true },
  ]));
  await writeFile(profile, JSON.stringify({ dataDir: sessions, dshInstall: install, dshProfile: { name: 'headless', home, patches: [patch] } }));
  const commandEnv = { ...env, DSH_HOME: home, DSH_AGENTS_HOME: join(root, label, 'agents-home') };
  const readHistory = id => withDshHistory(install, sessions, 'zstd', async store => {
    const handle = await store.open(id, 'read');
    try { return (await handle.read()).events; } finally { await handle.close(); }
  });
  async function run(inputs, id) {
    const steps = inputs.map((step, index) => ({ ...step, id: `fs_${id ? 'resume' : 'start'}_${index}` }));
    active = { steps, requests: 0, workspace, model };
    const sessionArg = id ? ['--session-id', id] : [];
    const args = original ? [stockCli, '--profile', 'headless', '--patch', patch, '--json', ...sessionArg]
      : ['headless', '--profile', profile, '--workspace', workspace, '--allow-tool', 'read', '--allow-tool', 'write',
        '--allow-tool', 'edit', ...(image ? ['--allow-tool', 'read_image'] : []), ...flags, '--json', ...sessionArg];
    const { stdout, stderr } = await exec(original ? process.execPath : cli, [...args, '--', prompt],
      { cwd: workspace, env: commandEnv, timeout: 70_000, maxBuffer: 8 * 1024 * 1024 })
      .catch(error => { throw active.failure ?? error; });
    if (active.failure) throw active.failure;
    assert.equal(active.requests, steps.length + 1);
    const lines = stdout.trim().split(/\r?\n/).map(line => JSON.parse(line));
    assert.equal(lines[0].type, 'session');
    assert.equal(lines.at(-1).text, chunks.join(''));
    const sessionId = lines[0].sessionId;
    if (id) assert.equal(sessionId, id);
    const events = await readHistory(sessionId);
    const toolResults = events.filter(event => event.type === 'tool/result');
    const results = steps.map(step => {
      const match = toolResults.find(item => item.data.message.toolCallId === step.id);
      assert.ok(match, step.id);
      if (step.name === 'read_image') {
        const attachment = match.data.message.content.find(block => block.type === 'image')?.attachment;
        assert.equal(attachment?.mediaType, 'image/png');
        assert.equal(attachment?.width, 5);
      }
      const output = normalizedToolResult(match, workspace);
      assert.equal(output.code, step.code, step.id + ' ' + label + ' ' + output.text);
      return output;
    });
    const workers = stderr.split(/\r?\n/).filter(line => line.startsWith('DSHR_NODE_IPC ')).length;
    return { sessionId, events, results, workers };
  }
  if (image) {
    const result = await run([
      write('observed.png', 'blocked', labels.unread),
      { ...read('observed.png'), name: 'read_image' },
      write('observed.png', 'observed as an image\n'),
    ]);
    assert.equal(await readFile(join(workspace, 'observed.png'), 'utf8'), 'observed as an image\n');
    assert.equal(result.workers, 0);
    return;
  }
  const first = await run(stages);
  assert.equal(await readFile(join(workspace, 'race.txt'), 'utf8'), 'outside agent write\n');
  assert.equal(await readFile(join(workspace, 'swapped.txt'), 'utf8'), 'outside replacement\n');
  assert.equal(await readFile(join(workspace, missing), 'utf8'), 'new version\n');
  await assert.rejects(stat(join(workspace, 'vanishing')), { code: 'ENOENT' });
  const second = await run(continued, first.sessionId);
  assert.deepEqual(second.events.slice(0, first.events.length), first.events);
  assert.equal(await readFile(join(workspace, target), 'utf8'), 'external three\n');
  return { codes: first.results.concat(second.results).map(row => row.code), workers: [first.workers, second.workers],
    results: first.results.concat(second.results) };
}

try {
  const variants = {
    original: await exercise('original', true),
    rust: await exercise('rust'),
    originalRead: await exercise('original-read', false, ['--read-backend', 'dsh']),
    originalMutation: await exercise('original-mutation', false, ['--mutation-backend', 'dsh']),
    originalBoth: await exercise('original-both', false, ['--read-backend', 'dsh', '--mutation-backend', 'dsh']),
  };
  for (const name of ['rust', 'originalRead', 'originalMutation', 'originalBoth']) {
    const result = variants[name];
    assert.deepEqual(result.results, variants.original.results, name);
    assert.deepEqual(result.workers, name === 'rust' ? [0, 0] : [1, 1]);
  }
  for (const variant of Object.values(variants)) delete variant.results;
  await exercise('native-image', false, [], true);
  await writeFile(report, JSON.stringify({ upstreamVersion, upstreamTag: 'dsh-v0.2.2-rc.5',
    upstreamCommit: '9c2670d3bce5275e0d1610272958121af87787bb', node: process.version, windowsBuild: release(),
    cliSha256: createHash('sha256').update(await readFile(cli)).digest('hex'), matchingCodesTextAndDiffs: true,
    sameInodeExternalChange: true, replacementInodeObserved: true, writesNeverClobberUnobservedFiles: true,
    repeatedMutationsRefreshObservation: true, restartClearsObservation: true, imageAuthorizesObservedWrite: true,
    originalPersistenceReadback: true, variants,
  }, null, 2) + '\n');
} finally {
  server.closeAllConnections();
  server.close();
}
