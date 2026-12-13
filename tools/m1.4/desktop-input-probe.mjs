// Read only the private renderer port of this isolated comparison profile.
import { openDesktop, until, selectConversation } from './desktop-renderer.mjs';

const [profile, session] = process.argv.slice(2);
const page = await openDesktop(profile);
try {
  await selectConversation(page, session);
  const editor = `[...document.querySelectorAll('[contenteditable="true"],textarea')]
    .find(e => e.getClientRects().length && !e.disabled && !e.closest('[inert]'))`;
  await until(() => page.evaluate(`(() => {
    const e = ${editor};
    if (!e || document.querySelector('[role=dialog]')) return false;
    if (${Boolean(session)} && ![...document.querySelectorAll('[data-chat-turn="1000"]')]
      .some(r => r.textContent.includes('保存并验证会话历史。1000') && r.getBoundingClientRect().top < innerHeight && r.getBoundingClientRect().bottom > 0)) return false;
    e.focus();
    if (document.activeElement !== e) return false;
    if (e.select) e.select();
    else getSelection().selectAllChildren(e);
    return true;
  })()`));
  const text = await page.evaluate(`(() => {
    const e = ${editor};
    return (e.value ?? e.textContent).includes('WWWWWWWW') ? 'MMMMMMMM' : 'WWWWWWWW';
  })()`);
  await page.command('Input.insertText', { text });
  await until(() => page.evaluate(`new Promise(resolve => requestAnimationFrame(() =>
    requestAnimationFrame(() => {
      const e = ${editor};
      resolve(Boolean(e?.getClientRects().length && (e.value ?? e.textContent).includes(${JSON.stringify(text)})));
    })))`));
  console.log('input-visible');
} finally {
  page.close();
}
