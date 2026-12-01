import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtemp, readdir } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [installation] = process.argv.slice(2);
const require = createRequire(join(resolve(installation), 'package.json'));
const load = pkg => import(pathToFileURL(require.resolve(pkg)));
const [{default: sharp}, {Context}, {default: Store}] = await Promise.all([
  load('sharp'), load('@deepseek-ai/cordis'), load('@deepseek-ai/dsh-attachment-local'),
]);
const version = require('@deepseek-ai/dsh-attachment-local/package.json').version;
assert.equal(version, '0.2.2-rc.5');
const root = await mkdtemp(join(tmpdir(), 'dshr-admission-oracle-'));
const create = () => sharp({ create: { width: 64, height: 48, channels: 3, background: '#ee1122' } });
const sha = data => 'sha256:' + createHash('sha256').update(data).digest('hex');
const results = [];
const context = new Context();
try {
  await context.plugin(Store, { dshHome: root });
  for (const [format, mediaType, metadata] of [
    ['png', 'image/png', false], ['jpeg', 'image/jpeg', false], ['webp', 'image/webp', false],
    ['gif', 'image/gif', false], ['jpeg', 'image/jpeg', true],
  ]) {
    const source = create();
    if (metadata) source.withMetadata({ orientation: 6 });
    const data = await source.toFormat(format).toBuffer();
    const ref = await context.attachments.saveImage({ data, mediaType, name: '核对.' + format });
    const identical = sha(data) === ref.attachmentId;
    assert.equal(identical, format !== 'gif' && !metadata);
    results.push({ format, metadata, identical, storedType: ref.mediaType });
  }
} finally {
  await context.fiber.dispose();
}

const batchRoot = await mkdtemp(join(tmpdir(), 'dshr-admission-batch-oracle-'));
const batch = new Context();
try {
  await batch.plugin(Store, { dshHome: batchRoot });
  const png = await create().png().toBuffer();
  await assert.rejects(batch.attachments.saveImages([
    {data: png, mediaType: 'image/png', name: 'first.png'},
    {data: png.subarray(0, 40), mediaType: 'image/png', name: 'partial.png'},
  ]));
  assert.deepEqual(await readdir(batchRoot), []);
} finally {
  await batch.fiber.dispose();
}
console.log(JSON.stringify({ version, cases: results, rejectedBatchPublishedNoObjects: true }));
