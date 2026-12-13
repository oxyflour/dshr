import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';
import { setTimeout as delay } from 'node:timers/promises';
import assert from 'node:assert/strict';

const page = await openDesktop(process.argv[2]);
const observed = [];
const short = 'another-session';
const long = 'desktop-history-benchmark';

function visible(id, turn) {
  return page.evaluate(`(() => {
    const root = document.querySelector('[data-conversation-session="${id}"]');
    const scroll = root?.querySelector('[data-conversation-scroll]');
    if (!scroll || !scroll.getClientRects().length || document.getElementById('root')?.inert) return false;
    const clip = scroll.getBoundingClientRect();
    return [...root.querySelectorAll('[data-chat-turn="${turn}"]')].some(row => {
      const bounds = row.getBoundingClientRect();
      return row.textContent.includes('保存并验证会话历史。${turn}')
        && bounds.bottom > clip.top && bounds.top < clip.bottom;
    });
  })()`);
}

async function session(id, turn) {
  await selectConversation(page, id);
  await until(() => visible(id, turn));
  observed.push(turn);
}

async function tab(label) {
  await until(() => page.evaluate(`(() => {
    const item = [...document.querySelectorAll('[role=tab]')].find(e =>
      e.getClientRects().length && e.textContent.trim() === '${label}');
    if (!item) return false;
    item.click();
    return true;
  })()`));
}

try {
  await session(short, 3);
  await session(long, 1000);
  await tab('轨迹');
  const firstMounted = await until(() => page.evaluate(`(() => {
    const panel = document.querySelector('[data-trajectory-scroll]');
    if (!panel?.getClientRects().length || !panel.textContent.includes('保存并验证会话历史。1000')) return false;
    return panel.textContent.match(/第 (\\d+) 轮/)?.[1];
  })()`));
  await delay(1200);
  const visibleTurns = await page.evaluate(`(() => {
    const panel = document.querySelector('[data-trajectory-scroll]');
    const box = panel.getBoundingClientRect();
    const result = [];
    const walker = document.createTreeWalker(panel, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const match = walker.currentNode.textContent.match(/第 (\\d+) 轮的问题/);
      if (!match) continue;
      const range = document.createRange();
      range.selectNodeContents(walker.currentNode);
      const r = range.getBoundingClientRect();
      if (r.top < box.bottom && r.bottom > box.top) result.push(Number(match[1]));
    }
    return result;
  })()`);
  assert.ok(visibleTurns.includes(1000));
  observed.push({ trajectoryFirstMounted: Number(firstMounted), visibleTurns });
  await tab('对话');
  await until(() => visible(long, 1000));
  observed.push(1000);
  await session(short, 3);
  await selectConversation(page, long);
  await session(short, 3);
  await delay(1200);
  assert.ok(await visible(short, 3));
  assert.ok(!await visible(long, 1000));
  console.log(JSON.stringify(observed));
} finally {
  page.close();
}
