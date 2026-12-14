import { createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import assert from 'node:assert/strict';
import { artifact, cache, fetchSources, versions } from './source.mjs';

fetchSources();
for (const pin of versions) {
  if (artifact(pin)) continue;
  const name = 'dsh-' + pin.tag.slice(5) + '.tgz';
  const response = await fetch('https://registry.npmjs.org/@deepseek-ai/dsh/-/' + name,
    { redirect: 'error', signal: AbortSignal.timeout(120000) });
  assert.equal(response.status, 200);
  const bytes = Buffer.from(await response.arrayBuffer());
  assert.equal('sha512-' + createHash('sha512').update(bytes).digest('base64'), pin.integrity);
  writeFileSync(join(cache, 'deepseek-ai-' + name), bytes, { flag: 'wx' });
}
