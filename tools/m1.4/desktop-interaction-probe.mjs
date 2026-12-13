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
  } else if (action === 'inspect') {
    console.log(JSON.stringify(await page.evaluate(`[...document.querySelectorAll('button,[role="option"],[role="radio"]')]
      .filter(el => el.getClientRects().length).map(el => [el.textContent.slice(0,50), el.getAttribute('aria-label')])`)));
  }
} finally {
  page.close();
}
