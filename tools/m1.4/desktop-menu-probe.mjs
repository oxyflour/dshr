import assert from 'node:assert/strict';
import { setTimeout as delay } from 'node:timers/promises';
import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';

const page = await openDesktop(process.argv[2]);
try {
  await selectConversation(page);
  const controls = `[...document.querySelectorAll('button,[role=menuitemradio],[role=menuitem]')]
    .filter(e => e.getClientRects().length && !e.disabled && !e.closest('[inert]'))`;
  async function click(label, menu) {
    const pos = await until(() => page.evaluate(`(() => {
      const target = ${controls}.find(e => e.textContent.trim() === ${JSON.stringify(label)}
        && Boolean(e.getAttribute('role')?.startsWith('menuitem')) === ${menu});
      if (!target) return false;
      const r = target.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`));
    for (const type of ['mousePressed', 'mouseReleased']) {
      await page.command('Input.dispatchMouseEvent', { type, ...pos, button: 'left', clickCount: 1 });
    }
    await delay(700);
  }
  await delay(2500);
  await click('工作区内修改', false);
  await click('仅可查看', true);
  await click('仅可查看', false);
  const state = await page.evaluate(`${controls}
    .filter(e => /^(仅可查看|工作区内修改|请选择模型)$/.test(e.textContent.trim()))
    .map(e => [e.textContent.trim(), e.getAttribute('role')])`);
  assert.ok(state.some(([label, role]) => label === '仅可查看' && !role));
  assert.ok(state.some(([label, role]) => label === '工作区内修改' && role?.startsWith('menuitem')));
  console.log(JSON.stringify(state));
} finally {
  page.close();
}
