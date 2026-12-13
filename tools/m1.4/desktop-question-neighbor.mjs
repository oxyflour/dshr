import assert from 'node:assert/strict';
import { join } from 'node:path';
import { completedTextHistory, historyTime, withDshHistory } from '../m0.5/session-history-fixture.mjs';

const [resources, root, action] = process.argv.slice(2);
const createdAt = historyTime - 60000;
const events = completedTextHistory(1).map(event => ({ ...event, time: createdAt + event.seq }));
const id = 'question-neighbor';
await withDshHistory(join(resources, 'app.asar', 'dsh'), join(root, 'native', 'sessions'), 'zstd', async store => {
  const handle = action === 'create'
    ? await store.create({ id, cwd: join(root, 'history workspace'), version: 4,
      createdAt, isSeeded: false, delegationDepth: 0 })
    : await store.open(id, 'read');
  try {
    if (action === 'create') await handle.append(events);
    else {
      const restored = await handle.read();
      assert.deepEqual(restored.events, events);
      console.log(JSON.stringify({ id, verified: events.length }));
    }
  } finally {
    await handle.close();
  }
});
