import { openDesktop, selectConversation, until } from '../../m1.4/desktop-renderer.mjs';
import { buildDomBoundsExpression } from './dom-bounds-extractor.mjs';

const page = await openDesktop(process.argv[2]);
const action = process.argv[3];
try {
  if (!action) {
    await selectConversation(page);
    await until(() => page.evaluate(`document.body.innerText.includes('选择工作区')`));
  } else if (action === 'history') {
    // First open the workspace. An offline guest may need the stock reconnect action.
    await page.evaluate(`document.querySelector('button[aria-label="打开侧边栏"]')?.click()`);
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
  } else if (action === 'open-settings') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const trigger = [...document.querySelectorAll('button')].find(b =>
        visible(b) && ((b.ariaLabel || '').includes('账号菜单') || (typeof b.className === 'string' && b.className.includes('_5Qcc8a_trigger'))));
      if (!trigger) return false;
      trigger.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const item = [...document.querySelectorAll('[role="menuitem"]')].find(el =>
        visible(el) && (el.innerText || el.textContent || '').includes('设置'));
      if (!item) return false;
      item.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const modal = document.querySelector('[data-shortcut-modal="settings"]');
      if (!modal || !modal.getClientRects().length) return false;
      const text = modal.innerText || modal.textContent || '';
      return text.includes('通用') || text.includes('模型');
    })()`));
  } else if (action === 'close-settings') {
    await page.evaluate(`(() => {
      const closeBtn = document.querySelector('[data-shortcut-modal="settings"] .AnXs9G_close');
      if (closeBtn) { closeBtn.click(); return; }
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    })()`);
    await until(() => page.evaluate(`(() => {
      const modal = document.querySelector('[data-shortcut-modal="settings"]');
      return !modal || !modal.getClientRects().length;
    })()`));
  } else if (action === 'open-rightbar') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const btn = [...document.querySelectorAll('button[aria-label="打开右侧边栏"], [data-sidebar-right-toggle]')].find(visible);
      if (!btn) return false;
      btn.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const panel = [...document.querySelectorAll('[data-rightbar-col], [data-sidebar-right-panel], .acoR2W_panel')].find(el =>
        visible(el) && !el.closest('[data-rightbar-collapsed="true"]') && el.getBoundingClientRect().width > 50);
      return Boolean(panel);
    })()`));
  } else if (action === 'toggle-session-panel') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const btn = [...document.querySelectorAll('button[data-session-panel-toggle], button[aria-label="会话面板"], button[aria-label*="会话面板"]')].find(visible);
      if (!btn) return false;
      btn.click();
      return true;
    })()`));
    await new Promise(r => setTimeout(r, 400));
  } else if (action === 'open-rightbar-files') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const entry = [...document.querySelectorAll('[data-sidebar-right-guide-entry="files"] button, button')].find(el =>
        visible(el) && (el.innerText || el.ariaLabel || '').includes('工作区文件'));
      if (!entry) return false;
      entry.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const page = document.querySelector('[data-files-page]');
      if (!page || !page.getClientRects().length) return false;
      const text = page.innerText || page.textContent || '';
      return text.includes('README.md') && text.includes('docs') && !text.includes('读取失败');
    })()`));
    await page.evaluate(`(() => {
      const page = document.querySelector('[data-files-page]');
      const docsBtn = [...(page?.querySelectorAll('button') || [])].find(b => (b.innerText || '').trim() === 'docs');
      docsBtn?.click();
    })()`);
    await until(() => page.evaluate(`(() => {
      const page = document.querySelector('[data-files-page]');
      return Boolean(page && (page.innerText || '').includes('guide.txt'));
    })()`));
  } else if (action === 'open-rightbar-file-preview') {
    await until(() => page.evaluate(`(() => {
      const page = document.querySelector('[data-files-page]');
      const btn = [...(page?.querySelectorAll('button') || [])].find(b => (b.innerText || '').includes('README.md'));
      if (!btn) return false;
      btn.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const right = [...document.querySelectorAll('[data-rightbar-col], [data-sidebar-right-panel], .acoR2W_panel')].find(el =>
        el.getClientRects().length && !el.closest('[data-rightbar-collapsed="true"]'));
      const text = right?.innerText || '';
      return text.includes('README.md') && !text.includes('无法打开该文件');
    })()`));
  } else if (action === 'open-rightbar-new-guide') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const right = [...document.querySelectorAll('[data-rightbar-col], [data-sidebar-right-panel], .acoR2W_panel')].find(el =>
        visible(el) && !el.closest('[data-rightbar-collapsed="true"]'));
      const plus = [...(right?.querySelectorAll('button[aria-label="新标签页"]') || [])].find(visible);
      if (!plus) return false;
      plus.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      return [...document.querySelectorAll('button[aria-label="选择 Shell"]')].some(visible);
    })()`));
  } else if (action === 'open-rightbar-terminal') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const btn = [...document.querySelectorAll('[data-sidebar-right-guide-entry="terminal"] button, button')].find(el =>
        visible(el) && (el.ariaLabel || el.innerText || '').includes('新建终端'));
      if (!btn) return false;
      btn.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const term = [...document.querySelectorAll('.xterm, [data-terminal-body], [data-terminal-screen]')].find(el =>
        el.getClientRects().length && el.getBoundingClientRect().width > 100 && el.getBoundingClientRect().height > 80);
      return Boolean(term);
    })()`));
  } else if (action === 'close-rightbar') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const btn = [...document.querySelectorAll('button[aria-label="收起右侧边栏"], [data-sidebar-right-toggle]')].find(visible);
      if (!btn) return false;
      btn.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const panel = [...document.querySelectorAll('[data-rightbar-col], [data-sidebar-right-panel], .acoR2W_panel')].find(el =>
        visible(el) && !el.closest('[data-rightbar-collapsed="true"]') && el.getBoundingClientRect().width > 50);
      const openBtn = [...document.querySelectorAll('button[aria-label="打开右侧边栏"]')].find(visible);
      return !panel && Boolean(openBtn);
    })()`));
  } else if (action === 'collapse-sidebar') {
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const btn = [...document.querySelectorAll('button[aria-label="收起侧边栏"]')].find(visible);
      if (!btn) return false;
      btn.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const openBtn = [...document.querySelectorAll('button[aria-label="打开侧边栏"]')].find(visible);
      const anyRow = [...document.querySelectorAll('[data-row-key]')].some(visible);
      return Boolean(openBtn) && !anyRow;
    })()`));
  } else if (action === 'bounds') {
    const result = await page.evaluate(buildDomBoundsExpression(process.argv[4] ?? ''));
    console.log(JSON.stringify(result));
  } else {
    const result = await page.evaluate(`(() => {
      const visible = el => el.getClientRects().length && !el.closest('[inert]');
      const editor = [...document.querySelectorAll('[contenteditable=true],textarea')].find(visible);
      const buttons = [...document.querySelectorAll('button,[role=menuitemradio]')].filter(visible);
      const button = buttons.find(b => b.ariaLabel?.startsWith('访问模式') ||
        (!b.getAttribute('role')?.startsWith('menuitem') && ['工作区内修改','仅可查看'].includes(b.innerText.trim())));
      const option = buttons.find(b => b.innerText.trim() === '仅可查看' && b.getAttribute('role')?.startsWith('menuitem'));
      const newSessionBtn = buttons.find(b =>
        (typeof b.className === 'string' && b.className.includes('newSession')) ||
        b.innerText.trim() === '新会话') ||
        buttons.find(b =>
          b.ariaLabel === '在“history workspace”中新建会话' ||
          b.ariaLabel === '新建会话');
      const sendBtn = buttons.find(b => {
        const label = (b.ariaLabel || b.getAttribute('aria-label') || b.innerText || '').trim();
        return label.startsWith('发送') || ['停止', '继续生成', '排队 · Enter'].includes(label);
      });
      const settingsModal = document.querySelector('[data-shortcut-modal="settings"]');
      const rightbar = [...document.querySelectorAll('[data-rightbar-col], [data-sidebar-right-panel], .acoR2W_panel')].find(el =>
        visible(el) && !el.closest('[data-rightbar-collapsed="true"]') && el.getBoundingClientRect().width > 50);
      const sessionPanel = [...document.querySelectorAll('aside[data-session-panel], aside[aria-label="会话面板"]')].find(visible);
      const filesPage = document.querySelector('[data-files-page]');
      const filesText = filesPage?.innerText || '';
      const termEl = [...document.querySelectorAll('.xterm, [data-terminal-body], [data-terminal-screen]')].find(el =>
        visible(el) && el.getBoundingClientRect().width > 100 && el.getBoundingClientRect().height > 80);
      const sidebarOpen = [...document.querySelectorAll('[data-row-key]')].some(visible);
      const expandSidebarBtn = [...document.querySelectorAll('button[aria-label="打开侧边栏"]')].find(visible);
      function center(el) {
        if (!el) return null;
        const rect = el.getBoundingClientRect();
        return [rect.x + rect.width / 2, rect.y + rect.height / 2].map(x => Math.round(x * devicePixelRatio));
      }
      return {
        blank: document.body.innerText.includes('探索未至之境') && document.body.innerText.includes('history workspace'),
        typed: (editor?.value ?? editor?.textContent ?? '').includes('77777777'),
        slashMenu: [...document.querySelectorAll('[role="listbox"], [role="menu"]')].some(visible),
        menu: !!option, readOnly: button?.innerText.trim() === '仅可查看',
        items: buttons.filter(b => b.getAttribute('role')?.startsWith('menuitem')).map(b => b.innerText.trim()),
        trigger: center(button), option: center(option),
        newSession: center(newSessionBtn), editor: center(editor), send: center(sendBtn),
        sidebarOpen,
        sidebarCollapsed: !sidebarOpen && Boolean(expandSidebarBtn),
        settingsOpen: Boolean(settingsModal && visible(settingsModal)),
        rightbarOpen: Boolean(rightbar),
        sessionPanelOpen: Boolean(sessionPanel),
        filesLoaded: Boolean(filesPage && visible(filesPage) && filesText.includes('README.md') && filesText.includes('docs') && !filesText.includes('读取失败')),
        nestedFileVisible: Boolean(filesPage && filesText.includes('guide.txt')),
        terminalReady: Boolean(termEl),
        scale: devicePixelRatio
      };
    })()`);
    console.log(JSON.stringify(result));
  }
} finally {
  page.close();
}
