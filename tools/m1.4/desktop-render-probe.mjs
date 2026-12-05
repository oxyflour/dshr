import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [profile, configPath, screenshotPath] = process.argv.slice(2);
const config = JSON.parse(await readFile(configPath, 'utf8'));
const signal = AbortSignal.timeout(85_000);
let phase = 'connect to the isolated renderer';

async function until(check) {
  while (!signal.aborted) {
    const value = await check();
    if (value) return value;
    await delay(35);
  }
  throw new Error(`Original Desktop could not ${phase}`, { cause: signal.reason });
}

async function connect(endpoint) {
  const url = new URL(endpoint);
  assert.equal(url.protocol, 'ws:');
  assert.equal(url.hostname, '127.0.0.1');
  const socket = new WebSocket(url);
  await once(socket, 'open', { signal });
  let id = 0;
  async function command(method, params) {
    const request = ++id;
    socket.send(JSON.stringify({ id: request, method, params }));
    for (;;) {
      const answer = JSON.parse((await once(socket, 'message', { signal }))[0].data);
      if (answer.id !== request) continue;
      assert.ok(!answer.error, answer.error?.message);
      return answer.result;
    }
  }
  return {
    command,
    async evaluate(expression) {
      const result = await command('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
      assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description ?? result.exceptionDetails?.text);
      return result.result.value;
    },
    close: () => socket.close(),
  };
}

const port = await until(async () => (await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')).split(/\r?\n/u)[0]);
assert.match(port, /^\d+$/u);
const renderer = await until(async () => {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal }).catch(() => null);
  if (!response) return null;
  const targets = (await response.json()).filter(target => target.type === 'page' && target.webSocketDebuggerUrl);
  for (const target of targets) {
    const page = await connect(target.webSocketDebuggerUrl);
    const mode = await page.evaluate(`Boolean(globalThis.__ModuleLoader__) ? 'workspace' : Boolean(globalThis.dshWelcome?.skip) ? 'welcome' : 'pending'`);
    if (mode === 'workspace') return page;
    if (mode === 'welcome') await page.evaluate(`setTimeout(() => globalThis.dshWelcome.skip().catch(() => {}), 0); true`);
    page.close();
  }
  return null;
});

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
  await until(() => renderer.evaluate(`(() => {
    const notice = [...document.querySelectorAll('[role="dialog"]')].find(dialog =>
      /^(预览版说明|Preview Notice)/.test(dialog.textContent.trim()));
    if (notice) {
      [...notice.querySelectorAll('button')].find(button => ['继续','Continue'].includes(button.textContent.trim()) && !button.disabled)?.click();
      return false;
    }
    if (document.getElementById('root')?.inert) return false;
    if (${view}) return true;
    const row = [...document.querySelectorAll('[data-row-key]')].find(element =>
      element.getAttribute('data-row-key') === 'session:' + ${id});
    if (row) {
      if (!globalThis.__dshrRenderProbeSelected) {
        globalThis.__dshrRenderProbeSelected = true;
        row.click();
      }
      return false;
    }
    const expanded = globalThis.__dshrRenderProbeExpanded ??= new WeakSet();
    for (const group of document.querySelectorAll('[role="treeitem"][aria-expanded="false"]')) {
      if (expanded.has(group)) continue;
      expanded.add(group);
      group.click();
    }
    return false;
  })()`));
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
