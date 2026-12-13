import { openDesktop, selectConversation, until } from './desktop-renderer.mjs';

const page = await openDesktop(process.argv[2]);
const steps = [];
async function button(label, click = true) {
  await until(() => page.evaluate(`(() => {
    const button = [...document.querySelectorAll('button')].find(e =>
      e.getClientRects().length && !e.disabled &&
      [e.getAttribute('aria-label'), e.textContent.trim()].includes(${JSON.stringify(label)}));
    if (!button) return false;
    if (${click}) button.click();
    return true;
  })()`));
  steps.push(label);
}

try {
  await selectConversation(page);
  await button('自动化任务');
  await button('Inspect report');
  await button('暂停任务');
  await button('已暂停');
  await button('Inspect report', false);
  console.log(JSON.stringify(steps));
} finally {
  page.close();
}
