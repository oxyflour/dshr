import { cp } from 'node:fs/promises';
import { join } from 'node:path';
import { completedTextHistory, historyTime, withDshHistory } from '../m0.5/session-history-fixture.mjs';

const [resources, root] = process.argv.slice(2);
const original = join(root, 'original', 'sessions');
const workspace = join(root, 'history workspace');
await withDshHistory(join(resources, 'app.asar', 'dsh'), original, 'zstd', async store => {
  // Keep the short history newer even if both files were created in one tick.
  const createdAt = historyTime + 60_000;
  const handle = await store.create({ id: 'another-session', cwd: workspace, version: 4,
    createdAt, isSeeded: false, delegationDepth: 0 });
  try {
    await handle.append(completedTextHistory(3).map(event => ({ ...event, time: createdAt + event.seq })));
  } finally {
    await handle.close();
  }
});
await cp(original, join(root, 'native', 'sessions'), { recursive: true });
