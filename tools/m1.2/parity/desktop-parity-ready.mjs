import { openDesktop, selectConversation, until } from '../../m1.4/desktop-renderer.mjs';

const page = await openDesktop(process.argv[2]);
const action = process.argv[3];
try {
  if (!action) {
    await selectConversation(page);
    await until(() => page.evaluate(`document.body.innerText.includes('选择工作区')`));
  } else if (action === 'history') {
    // First open the workspace. An offline guest may need the stock reconnect action.
    await until(() => page.evaluate(`(() => {
      const button = document.querySelector('button[aria-label="在“history workspace”中新建会话"]');
      if (!button) return false;
      button.click();
      return true;
    })()`));
    await until(() => page.evaluate(`document.body.innerText.includes('请选择模型') ||
      !!document.querySelector('[contenteditable=true]')`));
    await page.evaluate(`document.querySelector('button[aria-label="连接异常，点击立即重连"]')?.click()`);
    await selectConversation(page, 'desktop-history-benchmark');
    await until(() => page.evaluate(`document.body.innerText.includes('保存并验证会话历史。3')`));
    await page.evaluate(`document.querySelector('button[aria-label="收起侧边栏"]')?.click()`);
  } else {
    const result = await page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const editor = [...document.querySelectorAll('[contenteditable=true],textarea')].find(visible);
      const buttons = [...document.querySelectorAll('button,[role=menuitemradio]')].filter(visible);
      const button = buttons.find(b => b.ariaLabel?.startsWith('访问模式') ||
        (!b.getAttribute('role')?.startsWith('menuitem') && ['工作区内修改','仅可查看'].includes(b.innerText.trim())));
      const option = buttons.find(b => b.innerText.trim() === '仅可查看' && b.getAttribute('role')?.startsWith('menuitem'));
      function center(el) {
        if (!el) return null;
        const rect = el.getBoundingClientRect();
        return [rect.x + rect.width / 2, rect.y + rect.height / 2].map(x => Math.round(x * devicePixelRatio));
      }
      return {
        blank: document.body.innerText.includes('探索未至之境') && document.body.innerText.includes('history workspace'),
        typed: (editor?.value ?? editor?.textContent ?? '').includes('77777777'),
        menu: !!option, readOnly: button?.innerText.trim() === '仅可查看',
        items: buttons.filter(b => b.getAttribute('role')?.startsWith('menuitem')).map(b => b.innerText.trim()),
        trigger: center(button), option: center(option)
      };
    })()`);
    console.log(JSON.stringify(result));
  }
} finally {
  page.close();
}
