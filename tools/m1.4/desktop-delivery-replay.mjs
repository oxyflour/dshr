import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { deliveryHistory } from './desktop-delivery-history.mjs';
import { withDshHistory } from '../m0.5/session-history-fixture.mjs';

const [resources, root] = process.argv.slice(2);
await withDshHistory(join(resources, 'app.asar', 'dsh'), root, 'zstd', async store => {
  const handle = await store.open('desktop-history-benchmark', 'read');
  try {
    const { events } = await handle.read();
    const expected = deliveryHistory(3);
    assert.deepEqual(events.slice(0, expected.length), expected);
    const appended = events.slice(expected.length);
    const writes = [];
    for (const { type, data, seq } of appended) {
      const messages = type === 'user/message' ? [data] : type === 'agent/inbox/spliced' ? data.inserted : [];
      for (const message of messages ?? []) {
        if (message.source?.kind !== 'schedule') continue;
        const text = message.content.map(part => part.text).join('');
        writes.push({ type, seq, id: message.id, hasPrompt: text.includes('Read report'),
          textHash: createHash('sha256').update(text).digest('hex') });
      }
    }
    console.log(JSON.stringify({ verified: expected.length,
      errorCodes: appended.filter(e => e.type === 'turn/end' && e.data.reason.kind === 'error')
        .map(e => e.data.reason.error?.code),
      endings: appended.filter(e => e.type === 'turn/end').map(e => e.data.reason.kind),
      appended: appended.map(e => e.type), writes }));
  } finally {
    await handle.close();
  }
});
