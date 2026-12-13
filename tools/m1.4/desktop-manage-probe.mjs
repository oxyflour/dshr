import { setTimeout as delay } from 'node:timers/promises';
import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';

const page = await openDesktop(process.argv[2]);
const seen = [];
const controls = `[...document.querySelectorAll('button,[role=switch],[role=menuitem]')]
  .filter(e => e.getClientRects().length && !e.disabled && !e.closest('[inert]'))`;
const view = '显示代码工作视图';
const plugin = '启用 自定义插件索引';

async function act(label, checked = null, click = true) {
  await until(() => page.evaluate(`(() => {
    const e = ${controls}.find(el => [el.getAttribute('aria-label'), el.textContent.trim()]
      .includes(${JSON.stringify(label)}));
    if (!e || e.getAttribute('aria-checked') !== ${JSON.stringify(checked)}) return false;
    if (${click}) e.click();
    return true;
  })()`));
  seen.push([label, checked, click]);
  await delay(350);
}

async function settings() {
  await act('账号菜单');
  await act('设置Ctrl+,');
}

try {
  await selectConversation(page);
  await settings();
  await act(view, 'true');
  await act(view, 'false', false);
  await act('关闭');
  await settings();
  await act(view, 'false', false);
  await act('关闭');
  await act('插件');
  await act(plugin, 'false');
  await act(plugin, 'true', false);
  await act('新建会话');
  await act('插件');
  await act(plugin, 'true');
  await act(plugin, 'false', false);
  console.log(JSON.stringify(seen));
} finally {
  page.close();
}
