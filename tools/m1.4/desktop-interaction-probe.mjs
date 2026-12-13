import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';

const [profile, action, text] = process.argv.slice(2);
const page = await openDesktop(profile);
try {
  await selectConversation(page, 'desktop-history-benchmark');
  if (action === 'send') {
    await until(() => page.evaluate(`(() => {
      const e = [...document.querySelectorAll('[contenteditable="true"],textarea')]
        .find(el => el.getClientRects().length && !el.disabled && !el.closest('[inert]'));
      if (!e || document.querySelector('[role=dialog]')) return false;
      e.focus();
      return document.activeElement === e && !(e.value ?? e.textContent).trim();
    })()`));
    await page.command('Input.insertText', { text });
    for (const type of ['rawKeyDown', 'keyUp']) {
      await page.command('Input.dispatchKeyEvent', { type, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
    }
    await until(() => page.evaluate(`Boolean([...document.querySelectorAll('button[aria-label="停止生成"]')]
      .find(e => e.getClientRects().length && !e.disabled))`));
  } else if (action === 'answer') {
    await until(() => page.evaluate(`(() => {
      const matches = [...document.querySelectorAll('button[role="radio"]')]
        .filter(el => el.getClientRects().length && !el.disabled &&
          el.getAttribute('aria-label') === ${JSON.stringify(text)});
      if (matches.length !== 1) return false;
      matches[0].click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const selected = [...document.querySelectorAll('button[role="radio"][aria-checked="true"]')]
        .filter(el => el.getClientRects().length);
      if (selected.length !== 1 || selected[0].getAttribute('aria-label') !== ${JSON.stringify(text)}) return false;
      const submit = [...document.querySelectorAll('button')].filter(el =>
        el.getClientRects().length && !el.disabled && el.textContent.trim() === '提交');
      if (submit.length !== 1) return false;
      submit[0].click();
      return true;
    })()`));
  } else if (action === 'readonly') {
    await until(() => page.evaluate(`(() => {
      const mode = document.querySelector('button[aria-label="访问模式，当前：工作区内修改"]');
      if (!mode || mode.disabled || !mode.getClientRects().length) return false;
      mode.click();
      return true;
    })()`));
    await until(() => page.evaluate(`(() => {
      const options = [...document.querySelectorAll('button,[role^="menuitem"],[role="option"],[role="radio"]')]
        .filter(el => el.getClientRects().length && !el.disabled && el.textContent.trim() === '仅可查看');
      if (options.length !== 1) return false;
      options[0].click();
      return true;
    })()`));
    await until(() => page.evaluate(`Boolean(document.querySelector('button[aria-label="访问模式，当前：仅可查看"]'))`));
  } else if (action === 'reject' || action === 'allow') {
    const accepted = await page.evaluate(`(() => {
      const buttons = [...document.querySelectorAll('button')]
        .filter(el => el.getClientRects().length && !el.disabled);
      const unique = label => buttons.filter(el => el.textContent.trim() === label);
      const deny = unique('拒绝');
      const once = unique('允许一次');
      if (deny.length !== 1 || once.length !== 1 ||
          !buttons.some(el => el.textContent.includes('写入文件') && el.textContent.includes('color.txt'))) return false;
      ${action === 'allow' ? 'once' : 'deny'}[0].click();
      return true;
    })()`);
    if (!accepted) throw Error('unexpected test approval');
  } else if (action === 'stop') {
    await page.evaluate(`(() => {
      const button = document.querySelector('button[aria-label="停止生成"]');
      if (button?.getClientRects().length && !button.disabled) button.click();
    })()`);
  } else if (action === 'inspect') {
    console.log(JSON.stringify(await page.evaluate(`[...document.querySelectorAll('button,[role="option"],[role="radio"]')]
      .filter(el => el.getClientRects().length).map(el => [el.textContent.slice(0,50), el.getAttribute('aria-label')])`)));
  }
} finally {
  page.close();
}
