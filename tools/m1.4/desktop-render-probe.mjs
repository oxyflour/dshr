import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';

const [profile, configPath, screenshotPath] = process.argv.slice(2);
const config = JSON.parse(await readFile(configPath, 'utf8'));
const renderer = await openDesktop(profile);
let phase = 'prepare renderer';

const id = JSON.stringify(config.sessionId);
const view = `document.querySelector('[data-conversation-session=' + CSS.escape(${id}) + ']')`;
const rail = `document.querySelector('nav[aria-label="轮次导航"], nav[aria-label="Turn navigation"]')`;
const newest = JSON.stringify(config.newestPrefix);
const oldest = JSON.stringify(config.oldestPrefix);
const firstMark = `[...(${rail})?.querySelectorAll('button') ?? []].find(button => /第 ${config.firstTurn} 轮$|turn ${config.firstTurn}$/i.test(button.getAttribute('aria-label'))) `;
function visibleTurn(turn, text) {
  return `(() => {
    const view = ${view};
    if (!view || document.getElementById('root')?.inert) return false;
    const within = view.querySelector('[data-conversation-scroll]') ?? view;
    const clip = within.getBoundingClientRect();
    for (const row of view.querySelectorAll('[data-chat-turn="${turn}"]')) {
      if (!row.textContent.includes(${text}) || !row.getClientRects().length) continue;
      const bounds = row.getBoundingClientRect();
      if (bounds.bottom > Math.max(0, clip.top) && bounds.top < Math.min(innerHeight, clip.bottom)) return true;
    }
    return false;
  })()`;
}

async function observedFrame(turn, text) {
  const predicate = visibleTurn(turn, text);
  return until(() => renderer.evaluate(`${predicate} && new Promise(resolve => requestAnimationFrame(() =>
    requestAnimationFrame(() => resolve(${predicate} ? Date.now() : false))))`));
}

try {
  await renderer.command('Emulation.setDeviceMetricsOverride', { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });
  phase = 'open the selected persisted session';
  await selectConversation(renderer, config.sessionId);
  phase = 'display the latest reply';
  const newestFrameMs = await observedFrame(config.lastTurn, newest);
  phase = 'offer the oldest turn in the navigator';
  const oldestMountedAtOpen = await renderer.evaluate(`Boolean((${view}).querySelector('[data-chat-turn="${config.firstTurn}"]'))`);
  assert.equal(oldestMountedAtOpen, false);
  await until(() => renderer.evaluate(`Boolean((${rail})?.getBoundingClientRect().height)`));
  await renderer.evaluate(`(() => {
    const nav = ${rail};
    nav.dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));
    [...nav.querySelectorAll('div')].find(element => getComputedStyle(element).overflowY === 'auto').scrollTop = 0;
  })()`);
  phase = 'jump to the oldest turn';
  const jumpRequestedMs = await until(() => renderer.evaluate(`(() => {
    const control = ${firstMark};
    if (!control) return false;
    const started = Date.now();
    control.click();
    return started;
  })()`));
  const oldestFrameMs = await observedFrame(config.firstTurn, oldest);
  phase = 'return to the latest reply';
  const returnRequestedMs = await until(() => renderer.evaluate(`(() => {
    const control = document.querySelector('button[aria-label="回到底部"], button[aria-label="Back to bottom"]');
    if (!control) return false;
    const started = Date.now();
    control.click();
    return started;
  })()`));
  const returnedFrameMs = await observedFrame(config.lastTurn, newest);
  if (screenshotPath) {
    const { data } = await renderer.command('Page.captureScreenshot', { format: 'png' });
    await writeFile(screenshotPath, Buffer.from(data, 'base64'));
  }
  console.log(JSON.stringify({ newestFrameMs, jumpRequestedMs, oldestFrameMs, returnRequestedMs, returnedFrameMs, oldestMountedAtOpen }));
} catch (error) {
  throw new Error(`Original Desktop failed to ${phase}: ${error.message}`, { cause: error });
} finally {
  renderer.close();
}
