import assert from 'node:assert/strict';
import { join } from 'node:path';
import { completedTextHistory, withDshHistory } from '../m0.5/session-history-fixture.mjs';

const [resources, root] = process.argv.slice(2);
const observations = {};
await withDshHistory(join(resources, 'app.asar', 'dsh'), root, 'zstd', async store => {
  for (const [id, turns] of [['another-session', 3], ['desktop-history-benchmark', 1000]]) {
    const handle = await store.open(id, 'read');
    try {
      const { events } = await handle.read();
      const expected = completedTextHistory(turns);
      if (turns === 3) for (const event of expected) event.time += 60_000;
      assert.deepEqual(events.slice(0, expected.length), expected);
      observations[id] = { verified: expected.length, appended: events.slice(expected.length).map(e => e.type) };
    } finally {
      await handle.close();
    }
  }
});
console.log(JSON.stringify(observations));
