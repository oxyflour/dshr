import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';
import { setTimeout as delay } from 'node:timers/promises';

const page = await openDesktop(process.argv[2]);
try {
  await selectConversation(page, 'desktop-history-benchmark');
  const stop = `[...document.querySelectorAll('button[aria-label="停止生成"]')]
    .find(e => e.getClientRects().length && !e.disabled)`;
  const restart = process.argv[3] === 'restart';
  const stopTurn = !process.argv[3];
  if (stopTurn) {
    await until(() => page.evaluate(`(() => {
      const button = ${stop};
      if (!button) return false;
      button.click();
      return true;
    })()`));
  }
  // The model probe waits for real inference in the calling process.
  if (process.argv[3] !== 'model') {
    await delay(stopTurn ? 2000 : 6000);
    if (await page.evaluate(`Boolean(${stop})`)) throw new Error('delivery still running');
  }
  console.log(JSON.stringify({ restart, stopped: stopTurn }));
} finally {
  page.close();
}
