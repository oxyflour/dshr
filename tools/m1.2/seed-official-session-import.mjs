import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [archiveArg, imageArg, mode = 'one-shot'] = process.argv.slice(2);
assert.ok(archiveArg && imageArg, 'Pass the locked Desktop app.asar and a synthetic PNG');
assert.ok(['one-shot', 'continuable'].includes(mode));
const archive = resolve(archiveArg);
const require = createRequire(join(archive, 'dsh', 'package.json'));
const release = require(join(archive, 'package.json'));
assert.equal(release.version, '0.2.2-rc.5');
assert.equal(release.dshBuildCommit, '3f85d888b1297107937d9bd5b853f7e733e179a4');
const load = async name => import(pathToFileURL(require.resolve(`@deepseek-ai/${name}`)));
const { Context } = await load('cordis');

const target = resolve('target');
await mkdir(target, { recursive: true });
const root = await mkdtemp(join(target, 'm1-official-import-'));
const source = join(root, 'official');
const workspace = join(root, 'workspace');
const destination = join(root, 'dshr');
const script = join(root, 'script.json');
const reply = 'The imported conversation continued in Rust Core.';
await mkdir(workspace);
await writeFile(script, JSON.stringify([{ text: [reply] }]));

const app = new Context();
try {
  const persistence = await load('dsh-session-persistence-jsonl');
  const attachments = await load('dsh-attachment-local');
  await app.plugin(persistence, { root: join(source, 'sessions'), compression: 'zstd' });
  await app.plugin(attachments.default, { dshHome: source });
  const image = await app.attachments.saveImage({
    name: 'original-image.png', data: await readFile(resolve(imageArg)), mediaType: 'image/png',
  });
  const file = await app.attachments.saveFile({
    name: 'original-notes.txt', data: Buffer.from('Original fixture file bytes.\n'),
  });

  const time = Date.now();
  const parent = 'official-import-example';
  const child = 'official-import-child';
  const create = (id, extra = {}) => app.sessionPersistence.create({
    version: 4, id, cwd: workspace, createdAt: time, isSeeded: false, delegationDepth: 0, ...extra,
  });
  const history = await create(parent);
  await history.append([
    { type: 'turn/start', seq: 0, time, data: { turn: 1 } },
    { type: 'step/start', seq: 1, time, data: { turn: 1, step: 1 } },
    { type: 'user/message', seq: 2, time, surfaceOp: 'append', data: {
      id: 'original-import-prompt', role: 'user', source: { kind: 'user' }, content: [
        { type: 'file', attachment: file }, { type: 'image', attachment: image },
        { type: 'text', text: 'Original Desktop session and attachments.' },
      ],
    } },
    { type: 'step/end', seq: 3, time, data: { turn: 1, step: 1 } },
    { type: 'turn/end', seq: 4, time, data: { turn: 1, reason: { kind: 'completed' } } },
    ...(mode === 'continuable' ? [{ type: 'subagent/catalog', seq: 5, time, data: {
      version: 3, childId: child, childCreatedAt: time, mode, name: 'imported-helper', label: 'Imported helper',
    } }] : []),
  ]);
  await history.close();
  const subagent = await create(child, { origin: 'subagent', parentSession: parent, delegationDepth: 1 });
  await subagent.append([
    { type: 'subagent/descriptor', data: {
      version: 3, mode, provider: 'spawn', label: 'Imported helper',
      ...(mode === 'continuable' ? { agentProvider: 'deepseek-official', agentModel: 'deepseek-flash' } : {}),
    } },
    ...(mode === 'continuable' ? [
      { type: 'sandbox/mode', data: { mode: 'read-only', source: 'delegation' } },
      { type: 'approval/policy', data: { policy: 'never', source: 'delegation' } },
    ] : []),
    { type: 'turn/start', data: { turn: 1 } },
    { type: 'step/start', data: { turn: 1, step: 1 } },
    { type: 'user/message', surfaceOp: 'append', data: {
      id: 'imported-helper-input', role: 'user', source: { kind: 'user' },
      content: [{ type: 'text', text: 'Imported helper task.' }],
    } },
    { type: 'assistant/message', surfaceOp: 'append', data: {
      turn: 1, step: 1, stream: [], message: {
        id: 'imported-helper-reply', role: 'assistant', source: { kind: 'model', provider: 'scripted', model: 'fixture' },
        content: [{ type: 'text', text: 'Imported helper completed its task.' }],
      },
    } },
    { type: 'step/end', data: { turn: 1, step: 1 } },
    { type: 'turn/end', data: { turn: 1, reason: { kind: 'completed' } } },
  ].map((event, seq) => ({ ...event, seq, time })));
  await subagent.close();
  console.log(JSON.stringify({ source, workspace, destination, script, parent, child, reply, file, image }));
} finally {
  await app.fiber.dispose();
}
