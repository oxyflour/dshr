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
    const click = async label => until(() => page.evaluate(`(() => {
      const matches = [...document.querySelectorAll('button,[role="option"],[role="radio"]')]
        .filter(el => el.getClientRects().length && !el.disabled &&
          (el.textContent.trim() === ${JSON.stringify(label)} ||
           [...el.querySelectorAll('*')].some(span => span.textContent.trim() === ${JSON.stringify(label)})));
      if (matches.length !== 1) return false;
      matches[0].click();
      return true;
    })()`));
    await click(text);
    await click('提交');
  } else if (action === 'inspect') {
    console.log(JSON.stringify(await page.evaluate(`[...document.querySelectorAll('button,[role="option"],[role="radio"]')]
      .filter(el => el.getClientRects().length).map(el => [el.textContent.slice(0,50), el.getAttribute('aria-label')])`)));
  }
} finally {
  page.close();
}
