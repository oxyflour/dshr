import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

export async function withHeadlessBrowser(chrome, fixtureRoot, run, windowSize, timeoutMs = 25_000) {
  const profile = await mkdtemp(join(fixtureRoot, 'file-preview-browser-'));
  const child = spawn(chrome, ['--headless', '--disable-background-networking', '--no-first-run',
    '--no-default-browser-check', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
    ...(windowSize ? [`--window-size=${windowSize}`] : []), 'about:blank'],
    { windowsHide: true, stdio: 'ignore' });
  const closed = once(child, 'exit').catch(() => {});
  let socket;
  const deadline = AbortSignal.timeout(timeoutMs);
  async function eventually(check, failure) {
    while (!deadline.aborted && child.exitCode === null) {
      const result = await check();
      if (result) return result;
      await delay(100);
    }
    assert.fail(typeof failure === 'function' ? failure() : failure);
  }
  try {
    const target = await eventually(async () => {
      const port = await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '');
      if (!port) return;
      const response = await fetch(`http://127.0.0.1:${port.split(/\r?\n/)[0]}/json/list`, { signal: deadline });
      return (await response.json()).find(item => item.type === 'page');
    }, 'the isolated headless browser did not start');
    socket = new WebSocket(target.webSocketDebuggerUrl);
    await once(socket, 'open', { signal: deadline });
    let id = 0;
    const pending = new Map();
    socket.addEventListener('message', event => {
      const reply = JSON.parse(event.data);
      pending.get(reply.id)?.(reply);
    });
    async function command(method, params = {}) {
      const key = ++id;
      const abort = Promise.withResolvers();
      const expire = () => abort.reject(deadline.reason);
      deadline.throwIfAborted();
      deadline.addEventListener('abort', expire, { once: true });
      try {
        const reply = Promise.withResolvers();
        pending.set(key, reply.resolve);
        socket.send(JSON.stringify({ id: key, method, params }));
        const result = await Promise.race([reply.promise, abort.promise]);
        assert.ok(!result.error, `${method}: ${result.error?.message}`);
        return result.result;
      } finally {
        pending.delete(key);
        deadline.removeEventListener('abort', expire);
      }
    }
    async function evaluate(expression) {
      const result = await command('Runtime.evaluate', { expression, returnByValue: true });
      assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description ?? result.exceptionDetails?.text);
      return result.result.value;
    }
    return await run({ evaluate, eventually, command, profile });
  } finally {
    socket?.close();
    if (child.exitCode === null) child.kill();
    await closed;
  }
}

async function withOriginalBrowser(chrome, url, fixtureRoot, run, windowSize) {
  return withHeadlessBrowser(chrome, fixtureRoot, async ({ evaluate, eventually, command, profile }) => {
    const enqueue = entry => `
      (globalThis.__DSHR_FILE_PREVIEWS__ ??= []).push(${JSON.stringify(entry)});
      window.dispatchEvent(new Event('dshr:open-file-preview'));
    `;
    const navigation = await command('Page.navigate', { url: url.href });
    assert.ok(!navigation.errorText, navigation.errorText);
    await eventually(() => evaluate(`location.origin === ${JSON.stringify(url.origin)}
      && document.readyState === 'complete' && Boolean(globalThis.__ModuleLoader__)`), 'the original preview page did not finish loading');
    return await run({ evaluate, eventually, enqueue, command, profile });
  }, windowSize);
}

export async function verifySessionExport(chrome, url, fixtureRoot) {
  return withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, command, profile }) => {
    const downloadPath = join(profile, 'downloads');
    await command('Browser.setDownloadBehavior', { behavior: 'allow', downloadPath });
    await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
      async write(items) { globalThis.__exportedMarkdown = await (await items[0].getType('text/plain')).text(); },
      async writeText(text) { globalThis.__exportedMarkdown = text; },
    } })`);
    async function selectAction(label) {
      await eventually(() => evaluate(`(() => {
        const trigger = [...document.querySelectorAll('[data-context-menu-trigger]')]
          .find(button => button.className.includes('headerMenuButton'));
        if (!trigger) return false;
        trigger.click();
        return true;
      })()`), 'the original conversation header menu was unavailable');
      await eventually(() => evaluate(`(() => {
        const item = [...document.querySelectorAll('[role^="menuitem"]')]
          .find(node => ${JSON.stringify(label)}.includes(node.textContent.trim()));
        if (!item) return false;
        item.click();
        return true;
      })()`), `the original conversation menu did not provide ${label[0]}`);
    }
    await selectAction(['Copy Session as Markdown', '复制会话为 Markdown']);
    const markdown = await eventually(() => evaluate('globalThis.__exportedMarkdown'), 'the original copy action did not reach the clipboard');
    await selectAction(['Download session log', '下载 Session 日志']);
    const archive = await eventually(() => readFile(join(downloadPath, 'dsh-session-selected.zip')).catch(() => undefined),
      'the original download action did not save a ZIP file');
    return { markdown, archive };
  });
}

export async function verifySessionSkill(chrome, url, fixtureRoot) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually }) => {
    await eventually(() => evaluate(`(() => {
      const row = [...document.querySelectorAll('[data-tool="skill"][data-state="ok"]')]
        .find(card => card.textContent.includes('model-facts'));
      const toggle = row?.querySelector('[data-expandable]');
      if (!toggle) return false;
      toggle.click();
      return true;
    })()`), 'the original skill tool did not offer an expandable result');
    await eventually(() => evaluate(`Array.from(document.querySelectorAll('[data-tool="skill"] pre'))
      .some(body => body.textContent.includes('The fixture indicator is cerulean.'))`), 'expanding the original skill tool did not show its instructions');
    await eventually(() => evaluate(`(() => {
      const chip = document.querySelector('[title="/desk-guide"]');
      if (!chip) return false;
      chip.click();
      return true;
    })()`), 'the original transcript did not render the confirmed skill as a reference');
    await eventually(() => evaluate(`document.querySelector('[data-textpreview-state]')?.textContent
      .includes('Use the fixture guide to check the page.')`), 'activating the skill reference did not open its workspace file');
  });
}

// Exercise the installed browser client with the same message the native window sends.
export async function verifyFilePreview(chrome, url, fixtureRoot, request, address, expectedText, delivery) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    if (delivery) {
      await eventually(() => evaluate(`(() => {
        const cards = [...document.querySelectorAll('[data-presented-file]')];
        const card = cards.length === 1 ? cards[0] : null;
        if (card?.querySelector('[data-presented-description]')?.firstElementChild?.textContent.trim() !== ${JSON.stringify(delivery)}) return false;
        card.querySelector('button').click();
        return true;
      })()`), 'the original closing reply did not expose the delivered file');
      await eventually(() => evaluate(`(() => {
        const preview = document.querySelector('[data-textpreview-state]');
        return preview?.getAttribute('data-textpreview-url') === ${JSON.stringify(address)}
          && preview.querySelector('[data-textpreview-line="1"]')?.textContent.trim() === ${JSON.stringify(expectedText[0])};
      })()`), 'activating the original delivery card did not display the file');
    }
    await evaluate(enqueue(request));
    let last;
    async function rendered(line, text) {
      last = await evaluate(`(() => {
        const body = document.querySelector('[data-textpreview-state]');
        const row = body?.querySelector('[data-textpreview-target="${line}"]');
        return {
          matched: body?.getAttribute('data-textpreview-url') === ${JSON.stringify(address)}
            && row?.textContent.trim() === ${JSON.stringify(text)},
          queued: globalThis.__DSHR_FILE_PREVIEWS__?.length,
          state: body?.getAttribute('data-textpreview-state'),
          ready: document.readyState,
          runtime: Boolean(globalThis.__ModuleLoader__),
          dialog: [...document.querySelectorAll('[data-shortcut-modal]')].map(node => node.getAttribute('data-shortcut-modal')),
          visible: document.body?.innerText.trim().slice(0, 260),
        };
      })()`);
      return last?.matched;
    }
    await eventually(() => rendered(2, expectedText[1]), () => `the original preview did not render line 2: ${JSON.stringify(last)}`);
    await evaluate(enqueue({ ...request, line: 1 }));
    await eventually(() => rendered(1, expectedText[0]), () => `the original tab did not navigate to line 1: ${JSON.stringify(last)}`);
  });
}

export async function verifyOfficePreview(chrome, url, fixtureRoot, sessionId) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    let tree;
    await eventually(async () => {
      tree = await evaluate(`(() => {
        const folders = [...document.querySelectorAll('[data-files-entry="directory"]')];
        const folder = folders.find(node => node.querySelector(':scope > div > button')?.textContent.trim() === 'notes')
          ?.querySelector(':scope > div > button');
        if (folder && folder.getAttribute('aria-expanded') !== 'true') folder.click();
        return {
          found: Boolean(folder),
          state: document.querySelector('[data-files-state]')?.textContent,
          tabs: [...document.querySelectorAll('[role="tab"]')].map(tab => tab.textContent),
          visible: document.body?.innerText.trim().slice(0, 420),
        };
      })()`);
      return tree.found;
    }, () => `the original workspace tree did not show the notes folder: ${JSON.stringify(tree)}`);
    let files;
    await eventually(async () => {
      files = await evaluate(`(() => {
        const entries = [...document.querySelectorAll('[data-files-entry="file"]')];
        const file = entries.map(node => node.querySelector(':scope > div > button'))
          .find(button => button?.textContent.trim() === '说明 #1.docx');
        file?.click();
        return { found: Boolean(file), paths: entries.map(entry => entry.dataset.filesPath) };
      })()`);
      return files.found;
    }, () => `the original workspace tree did not offer the Word file: ${JSON.stringify(files)}`);
    for (const [path, marker] of [['notes/说明 #1.docx', 'Original document heading'], ['notes/brief.pptx', 'Original slide heading']]) {
      if (path.endsWith('.pptx')) await evaluate(enqueue({ sessionId, path }));
      let state;
      await eventually(async () => {
        state = await evaluate(`(() => {
          const page = document.querySelector('[data-pdf-preview] [data-pdf-page="1"]');
          const surface = page?.querySelector('[data-document-zoom-surface]:not([hidden])');
          const canvas = surface?.querySelector('canvas');
          return {
            text: surface?.querySelector('[data-pdf-text]')?.textContent,
            rendered: canvas?.width > 300 && canvas.height > 300,
            failure: document.querySelector('[data-textpreview-failed], [data-pdf-preview] [role="alert"]')?.textContent,
            pending: globalThis.__DSHR_FILE_PREVIEWS__?.length,
          };
        })()`);
        return state.rendered && state.text?.includes(marker);
      }, () => `the original ${path} preview did not render: ${JSON.stringify(state)}`);
    }
    await evaluate(enqueue({ sessionId, path: 'notes/budget.xlsx' }));
    await eventually(() => evaluate(`(() => {
      const workbook = document.querySelector('[data-excel-preview]');
      return workbook?.querySelector('.luckysheet-sheets-item-active')?.textContent.trim() === 'Office budget'
        && Boolean(workbook.querySelector('canvas')) && Boolean(workbook.querySelector('[data-excel-formula-warning]'));
    })()`), 'the original spreadsheet did not display its worksheets and formula notice');
    await eventually(() => evaluate(`(() => {
      const tab = [...document.querySelectorAll('[data-excel-preview] .luckysheet-sheets-item')]
        .find(node => node.textContent.trim() === 'Office totals');
      if (!tab) return false;
      tab.click();
      return true;
    })()`), 'the original spreadsheet did not offer a selectable second worksheet');
    await eventually(() => evaluate(`document.querySelector('[data-excel-preview] .luckysheet-sheets-item-active')
      ?.textContent.trim() === 'Office totals'`), 'clicking the second worksheet did not activate it');
  });
}

export async function verifyWorkspaceReview(chrome, url, fixtureRoot, request) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    await evaluate(enqueue(request));
    let facts;
    await eventually(async () => {
      facts = await evaluate(`(() => {
        const review = document.querySelector('[data-changes-review]');
        return { file: review?.querySelector('[data-review-file]')?.dataset.reviewFile,
          state: review?.dataset.reviewState, text: review?.textContent.slice(0, 300),
          queued: globalThis.__DSHR_FILE_PREVIEWS__?.length };
      })()`);
      return facts.file === 'a-edited.txt' && facts.text?.includes('original line') && facts.text?.includes('revised line');
    }, () => `the original worktree review did not render its first comparison: ${JSON.stringify(facts)}`);
    await eventually(() => evaluate(`Boolean(document.querySelector('[data-changes-review] [data-review-view="split"] [data-diff-side="left"]'))`), 'the original review did not start in split view');
    await evaluate(`document.querySelector('[data-review-tool="split"]').click()`);
    await eventually(() => evaluate(`Boolean(document.querySelector('[data-review-view="unified"]'))`), 'the original unified view did not appear');
    await evaluate(`document.querySelector('[data-review-tool="split"]').click()`);
    await eventually(() => evaluate(`Boolean(document.querySelector('[data-review-view="split"]'))`), 'the original split view did not appear');
    await evaluate(`document.querySelector('[data-review-tool="wrap"]').click()`);
    await eventually(() => evaluate(`Boolean(document.querySelector('[data-review-wrap]'))`), 'the original wrap control did not activate');
    await evaluate(`document.querySelector('[data-review-file]').click()`);
    await eventually(() => evaluate(`(() => {
      const item = [...document.querySelectorAll('[role^="menuitem"]')].find(node => node.textContent.includes('ignored.txt'));
      if (!item) return false;
      item.click();
      return true;
    })()`), 'the original file selector did not list the ignored file');
    await eventually(() => evaluate(`document.querySelector('[data-review-file]')?.getAttribute('data-review-file') === 'ignored.txt'
      && document.querySelector('[data-review-view]')?.textContent.includes('captured source')`), 'the original review did not switch to the ignored file');
    await evaluate(`document.querySelector('[data-review-tool="open-file"]').click()`);
    await eventually(() => evaluate(`document.querySelector('[data-textpreview-line="1"]')?.textContent.trim() === 'captured source'`), 'the original review did not open the selected file');
    await evaluate(enqueue({ ...request, index: 1 }));
    await eventually(() => evaluate(`document.querySelector('[data-review-file]')?.getAttribute('data-review-file') === 'external.txt'
      && document.querySelector('[data-review-view]')?.textContent.includes('external source')`),
    'the review entry did not apply the supplied file index');
  });
}

async function dismissPreviewNotice(evaluate, eventually) {
  await eventually(() => evaluate(`(() => {
    const notice = [...document.querySelectorAll('[role="dialog"]')].find(dialog =>
      ['预览版说明', 'Preview Notice'].some(title => dialog.textContent.startsWith(title)));
    if (notice) {
      const proceed = [...notice.querySelectorAll('button')].find(button =>
        ['继续', 'Continue'].includes(button.textContent.trim()));
      if (proceed && !proceed.disabled) proceed.click();
      return false;
    }
    return !!document.querySelector('[data-conversation-session]') && !document.getElementById('root')?.inert;
  })()`), 'the original preview notice did not release the conversation');
}

export async function verifyScheduleTaskDetail(chrome, url, fixtureRoot, sessionId) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    await dismissPreviewNotice(evaluate, eventually);
    await evaluate(enqueue({ sessionId, scheduleTaskId: 'schedule-owned' }));
    let state;
    await eventually(async () => {
      state = await evaluate(`({
        prompt: Array.from(document.querySelectorAll('aside textarea'), field => field.value)
          .includes('Local fixture schedule prompt'),
        text: document.body.innerText.slice(-500),
        queued: globalThis.__DSHR_FILE_PREVIEWS__?.length,
      })`);
      return state.prompt;
    }, () => `the native request did not open the original schedule detail: ${JSON.stringify(state)}`);
  }, '1600,1000');
}

export async function verifyTurnNavigation(chrome, url, fixtureRoot, firstTurn, lastTurn, setDeveloperTools) {
  let phase = 'open conversation';
  try {
    await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
      await dismissPreviewNotice(evaluate, eventually);
      const rail = `document.querySelector('nav[aria-label="轮次导航"], nav[aria-label="Turn navigation"]')`;
      const first = `[...(${rail})?.querySelectorAll('button') ?? []].find(button =>
        ${JSON.stringify([`加载并跳转到第 ${firstTurn} 轮`, `Load and jump to turn ${firstTurn}`])}.includes(button.getAttribute('aria-label')))`;
      const recentRow = `document.querySelector('[data-chat-turn="${lastTurn}"]')`;
      const earlyRow = `document.querySelector('[data-chat-turn="${firstTurn}"]')`;
      const scroller = `[...(${rail}).querySelectorAll('div')].find(el => getComputedStyle(el).overflowY === 'auto')`;
      await eventually(() => evaluate(`Boolean(${rail} && ${recentRow} && (${scroller})?.clientHeight)`),
        'the original rail and latest turn did not render at desktop width');
      assert.equal(await evaluate(`Boolean(${earlyRow})`), false, 'the first turn should require loading history');
      phase = 'scroll the turn rail';
      await evaluate(`(() => {
        (${rail}).dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));
        (${scroller}).scrollTop = 0;
      })()`);
      let snapshot;
      await eventually(async () => {
        snapshot = await evaluate(`({ found: Boolean(${first}), labels: [...(${rail}).querySelectorAll('button')]
          .map(button => button.getAttribute('aria-label')), top: (${scroller}).scrollTop, height: (${scroller}).clientHeight })`);
        return snapshot.found;
      }, () => `the original navigation did not offer the earliest unloaded turn: ${JSON.stringify(snapshot)}`);
      phase = 'preview the earliest turn';
      await evaluate(`(${first}).dispatchEvent(new PointerEvent('pointermove', { bubbles: true }))`);
      await eventually(() => evaluate(`(${rail}).querySelector('[role="tooltip"]')?.textContent.includes('轮次导航题目 1')`),
        'the original unloaded turn did not preview its prompt');
      phase = 'load and jump to the compacted turn';
      await evaluate(`(${first}).click()`);
      await eventually(() => evaluate(`Boolean((${earlyRow})?.textContent.includes('轮次导航题目 1'))
        && Boolean((${rail}).querySelector('[aria-current="true"]')?.getAttribute('aria-label')?.match(/第 ${firstTurn} 轮|turn ${firstTurn}$/))`),
        'the original navigation did not page through to the selected compacted turn');
      phase = 'return to the latest turn';
      await eventually(() => evaluate(`(() => {
        const button = [...document.querySelectorAll('button[aria-label]')].find(button =>
          /回到.*底部|返回.*底部|滚动到.*底部|bottom/i.test(button.getAttribute('aria-label')));
        if (!button) return false;
        button.click();
        return true;
      })()`), 'the original transcript did not offer return to bottom');
      await eventually(() => evaluate(`Boolean(document.querySelector('[data-chat-following-tail]') && ${recentRow})`),
        'the original transcript did not resume following the last turn');
      phase = 'open the original trajectory from the native request';
      const selected = await evaluate('globalThis.__DSHR_SELECTED_SESSION__');
      const search = `document.querySelector('input[aria-label="搜索轨迹"], input[aria-label="Search trajectory"]')`;
      await evaluate(enqueue({ sessionId: selected + '-other', openTrajectory: true }));
      await eventually(() => evaluate('globalThis.__DSHR_FILE_PREVIEWS__.length === 0'),
        'the unrelated session trajectory request was not discarded');
      assert.equal(await evaluate(`Boolean(${search})`), false);
      const request = enqueue({ sessionId: selected, openTrajectory: true });
      await evaluate(request);
      await eventually(() => evaluate(`Boolean(${search})`), 'the original trajectory toolbar did not open');
      phase = 'search the same session trajectory';
      await evaluate(`(() => {
        const input = ${search};
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, '轮次导航题目 1');
        input.dispatchEvent(new Event('input', { bubbles: true }));
      })()`);
      await eventually(() => evaluate(`Boolean(document.querySelector('[data-search-match="true"]'))`),
        'the original trajectory did not mark a matching history record');
      phase = 'reopen trajectory while the same window is on chat';
      await evaluate(`[...document.querySelectorAll('[data-conversation-tabs] [role="tab"]')].find(button =>
        ['对话', 'Chat'].includes(button.textContent.trim())).click()`);
      await eventually(() => evaluate(`Boolean(${recentRow}) && !(${search})`), 'the original chat tab did not reopen');
      await evaluate(request);
      await eventually(() => evaluate(`Boolean(${search})`), 'the repeated native request did not reselect trajectory');
      phase = 'respect the original developer-tools preference';
      await setDeveloperTools(false);
      await eventually(() => evaluate(`Boolean(${recentRow}) && !(${search})`), 'disabling developer tools did not restore chat');
      await evaluate(request);
      await eventually(() => evaluate(`Boolean(document.querySelector('[data-dshr-trajectory-unavailable]')) && !(${search})`),
        'the disabled view did not report that trajectory is unavailable');
      await setDeveloperTools(true);
      await evaluate(request);
      await eventually(() => evaluate(`Boolean(${search}) && !document.querySelector('[data-dshr-trajectory-unavailable]')`),
        'the re-enabled view did not reopen');
      phase = 'select trajectory from the narrow-window view menu';
      await evaluate(`[...document.querySelectorAll('[data-conversation-tabs] [role="tab"]')].find(button =>
        ['对话', 'Chat'].includes(button.textContent.trim())).click()`);
      await evaluate(`document.querySelector('[data-conversation-tabs]').parentElement.style.width = '160px'`);
      await eventually(() => evaluate(`(() => {
        const tabs = document.querySelector('[data-conversation-tabs]');
        return !!tabs?.parentElement.querySelector('button[aria-haspopup="menu"]') &&
          ![...tabs.querySelectorAll('[role="tab"]')].some(button => ['轨迹', 'Trajectory'].includes(button.textContent.trim()));
      })()`), 'the narrow original window did not place trajectory in the view menu');
      await evaluate(request);
      await eventually(() => evaluate(`Boolean(${search})`), 'the trajectory request did not select the overflow view');
    }, '1600,1000');
  } catch (error) {
    throw new Error(`Original turn navigation could not ${phase}: ${error.message}`, { cause: error });
  }
}

export async function verifyMessageFeedback(chrome, url, fixtureRoot, sessionId, messageId) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    await dismissPreviewNotice(evaluate, eventually);
    const like = `[...document.querySelectorAll('button[aria-label]')].find(button =>
      ['好的回答', 'Good response'].includes(button.getAttribute('aria-label')))`;
    await eventually(() => evaluate(`(() => {
      const button = ${like};
      if (!button) return false;
      button.dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType: 'mouse' }));
      return true;
    })()`), 'the original reply did not expose feedback controls');
    const active = `[...document.querySelectorAll('button[aria-pressed="true"]')].find(button =>
      ['取消标记', 'Remove rating'].includes(button.getAttribute('aria-label')))`;
    await eventually(() => evaluate(`Boolean(${active})`), 'the original reply did not restore the saved rating');
    await evaluate(enqueue({ sessionId, openFeedback: { kind: 'message', messageId, rating: 'negative' } }));
    await eventually(() => evaluate(`!!document.querySelector('button[aria-label="有问题的回答"][aria-pressed="false"], button[aria-label="Bad response"][aria-pressed="false"]')`),
      'the original action did not retract the rating');
    await evaluate(enqueue({ sessionId, openFeedback: { kind: 'message', messageId, rating: 'positive' } }));
    const dialog = `[...document.querySelectorAll('[role="dialog"]')].find(el =>
      ['提交反馈', 'Submit feedback'].some(title => el.textContent.includes(title)))`;
    await eventually(() => evaluate(`Boolean((${dialog})?.querySelector('textarea'))`),
      'the native rating request did not open the original feedback form');
    await evaluate(`(() => {
      const form = ${dialog};
      form.querySelector('[role="group"] button').click();
      const field = form.querySelector('textarea');
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(field, '从原版界面提交。');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await eventually(() => evaluate(`(() => {
      const form = ${dialog};
      const send = [...(form?.querySelectorAll('button') ?? [])].find(button =>
        ['提交', 'Submit'].includes(button.textContent.trim()));
      if (!send || send.disabled || !form.querySelector('[role="group"] button[aria-pressed="true"]')) return false;
      send.click();
      return true;
    })()`), 'the original feedback form did not submit');
    await eventually(() => evaluate(`!(${dialog}) && Boolean(${active})`),
      'the original feedback form did not acknowledge the new rating');
  });
}

export async function verifySessionFeedback(chrome, url, fixtureRoot, sessionId) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    await dismissPreviewNotice(evaluate, eventually);
    await evaluate(enqueue({ sessionId, openFeedback: { kind: 'session' } }));
    const dialog = `[...document.querySelectorAll('[role="dialog"]')].find(el =>
      ['提交反馈', 'Submit feedback'].some(title => el.textContent.includes(title)))`;
    let observation;
    await eventually(async () => {
      observation = await evaluate(`({
        form: Boolean((${dialog})?.querySelector('textarea')),
        queued: globalThis.__DSHR_FILE_PREVIEWS__?.length,
        views: Array.from(document.querySelectorAll('[data-conversation-session]'), view => view.dataset.conversationSession),
        dialogs: Array.from(document.querySelectorAll('[role="dialog"]'), element => element.textContent.slice(0, 80)),
      })`);
      return observation?.form;
    }, () => `the native request did not open the original session feedback form: ${JSON.stringify(observation)}`);
    await evaluate(`(() => {
      const field = (${dialog}).querySelector('textarea');
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(field, '从会话反馈表单填写。');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    })()`);
    await evaluate(`[...(${dialog}).querySelectorAll('button')].find(button =>
      ['提交', 'Submit'].includes(button.textContent.trim())).click()`);
    await eventually(() => evaluate(`!(${dialog}) && ['感谢你的反馈', 'Thank you for your feedback'].some(
      thanks => document.body.textContent.includes(thanks))`), 'the original form did not acknowledge stored session feedback');
  });
}

export async function verifyAgentTeamBoard(chrome, url, fixtureRoot, sessionId) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    await evaluate(enqueue({ sessionId, openSubagentCatalog: true }));
    await eventually(() => evaluate(`(() => {
      const task = document.querySelector('[data-team-panel] [data-team-task="task-1"][data-status="completed"]');
      if (!task?.textContent.includes('Review fixture checklist')) return false;
      const details = task.querySelector('button');
      if (!details) return false;
      details.click();
      return true;
    })()`), 'the original Team board did not render the completed root task');
    await eventually(() => evaluate(`document.querySelector('[data-team-task-details]')?.textContent
      .includes('Check the agreed deployment steps.')`), 'the original Team board did not expand the recorded task');
    await evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`);
    const teamSwitch = `[...document.querySelectorAll('button[role="switch"]')].find(toggle =>
      ['启用智能体团队协作', 'Enable agent teamwork'].includes(toggle.getAttribute('aria-label')))`;
    async function selectTeam(currentlyEnabled) {
      const checked = JSON.stringify(String(currentlyEnabled));
      await eventually(() => evaluate(`(() => {
        const toggle = ${teamSwitch};
        if (toggle?.getAttribute('aria-checked') === ${checked} && !toggle.disabled) {
          toggle.click();
          return true;
        }
        if (document.getElementById('root')?.inert) return false;
        const menu = document.querySelector('button[aria-haspopup="menu"] [data-model-id]')?.closest('button');
        if (menu?.getAttribute('aria-expanded') === 'false' && !menu.disabled) menu.click();
        return false;
      })()`), `the original model menu did not show the Team switch as ${currentlyEnabled}`);
    }
    await selectTeam(true);
    await eventually(() => evaluate(`(() => {
      const confirm = [...document.querySelectorAll('[role="dialog"] button')]
        .find(button => ['确认停用', 'Disable'].includes(button.textContent.trim()));
      if (confirm) { confirm.click(); return true; }
      return (${teamSwitch})?.getAttribute('aria-checked') === 'false';
    })()`), 'the original model menu could not disable the Team');
    await selectTeam(false);
    await eventually(() => evaluate(`(${teamSwitch})?.getAttribute('aria-checked') === 'true'`),
      'the original model menu could not re-enable the Team');
  });
}

export async function verifySubagentSidebar(chrome, url, fixtureRoot, sessionId) {
  await withOriginalBrowser(chrome, url, fixtureRoot, async ({ evaluate, eventually, enqueue }) => {
    const mainShows = text => evaluate(`[...document.querySelectorAll('[data-conversation-session]')]
      .some(node => !node.closest('[data-sidebar-chat]') && node.getClientRects().length
        && node.innerText.includes(${JSON.stringify(text)}))`);
    const rootVisible = () => mainShows('Selected parent transcript.');
    await eventually(rootVisible, 'the selected root transcript did not render');
    await evaluate(enqueue({ sessionId: 'other', openSubagentCatalog: true })
      + enqueue({ sessionId: 'other', childSessionId: 'one-shot', mode: 'one-shot' })
      + enqueue({ sessionId, childSessionId: 'foreign', mode: 'continuable' })
      + enqueue({ sessionId, childSessionId: 'one-shot', mode: 'continuable' })
      + enqueue({ sessionId, childSessionId: 'named', mode: 'continuable' }));
    const panels = () => evaluate(`Array.from(document.querySelectorAll('[data-sidebar-chat]'), panel => ({
      text: panel.innerText,
      composer: [...panel.querySelectorAll('[contenteditable="true"], textarea')].some(editor =>
        !editor.disabled && !editor.readOnly && editor.getClientRects().length > 0),
      readOnly: [...panel.querySelectorAll('[role="status"] strong')].some(title =>
        ['One-shot subagent record', '一次性子智能体记录'].includes(title.textContent)),
    }))`);
    let rendered;
    await eventually(async () => {
      rendered = await panels();
      return rendered.some(panel => panel.text.includes('Continuable child transcript.') && panel.composer);
    }, () => `the original continuable child sidebar did not render its transcript and composer: ${JSON.stringify(rendered)}`);
    assert.equal(rendered.length, 1, 'only the matching direct child may open');
    assert.equal(await rootVisible(), true);
    assert.equal(await evaluate(`Boolean(document.querySelector('[data-subagent-panel]'))`), false);

    await evaluate(enqueue({ sessionId, childSessionId: 'one-shot', mode: 'one-shot' }));
    await eventually(async () => {
      rendered = await panels();
      return rendered.some(panel => panel.text.includes('One-shot child transcript.') && panel.readOnly && !panel.composer);
    }, () => `the original one-shot child sidebar did not render its transcript: ${JSON.stringify(rendered)}`);
    assert.equal(await rootVisible(), true);

    const openCatalog = () => evaluate(enqueue({ sessionId, openSubagentCatalog: true }));
    const row = (description, level) => `[...document.querySelectorAll('[data-subagent-panel] [role="treeitem"][aria-level="${level}"]')]
      .find(row => row.getAttribute('aria-label').startsWith(${JSON.stringify(description)}))`;
    const continuationRow = row('Continuation task', 1);
    const nestedRow = row('Nested inspection', 2);
    const rowStatus = selector => evaluate(`(${selector})?.getAttribute('aria-label')`);
    const completed = status => / · (completed|已完成)(?: |$)/.test(status ?? '');
    const running = status => / · (running|正在运行)(?: |$)/.test(status ?? '');
    const assertActivity = async (matches, message) => {
      let status;
      await eventually(async () => matches(status = await rowStatus(continuationRow)), () => `${message}: ${status}`);
    };

    await openCatalog();
    await assertActivity(completed, 'the catalog did not show the settled direct child');
    const externalRow = row('Outside execution', 1);
    assert.equal(await evaluate(`(${externalRow})?.getAttribute('aria-disabled')`), 'true');
    assert.equal(await evaluate(`Boolean((${externalRow})?.querySelector('button'))`), false);
    await writeFile(join(fixtureRoot, 'catalog-start-child'), '');
    await assertActivity(running, 'the open catalog did not show the live Rust child');

    const expandBranch = () => eventually(() => evaluate(`(() => {
      const branch = (${continuationRow});
      if (branch?.getAttribute('aria-expanded') === 'true') return true;
      const disclosure = branch?.querySelector('button[class*="disclosure"]');
      if (!disclosure) return false;
      disclosure.click();
      return true;
    })()`), 'the original catalog did not expose the nested branch');
    await expandBranch();
    await eventually(() => evaluate(`Boolean((${nestedRow})?.querySelector('button[class*="sidebarButton"]'))`),
      'the nested catalog row did not offer the sidebar action');
    await evaluate(enqueue({ sessionId, parentSessionId: 'named', childSessionId: 'nested', mode: 'one-shot' }));
    await eventually(async () => (await panels()).some(panel => panel.text.includes('Nested child transcript.') && panel.readOnly),
      'the original sidebar did not open the nested child with its direct parent');
    assert.equal(await rootVisible(), true);
    await writeFile(join(fixtureRoot, 'catalog-stop-child'), '');
    await openCatalog();
    await assertActivity(completed, 'the catalog did not clear the live indicator when the child finished');

    await expandBranch();
    await eventually(() => evaluate(`Boolean(${nestedRow})`), 'the original catalog did not expose the nested child');
    await evaluate(enqueue({ sessionId, parentSessionId: 'named', childSessionId: 'nested', mode: 'one-shot', openInConversation: true }));
    await eventually(() => mainShows('Nested child transcript.'), 'the nested child did not open in the original main view');
    await openCatalog();
    await eventually(rootVisible, 'the native request did not return to its selected parent conversation');
    let reopened;
    await eventually(async () => {
      reopened = await evaluate(`({
        label: (${continuationRow})?.getAttribute('aria-label'),
        triggers: [...document.querySelectorAll('[data-subagent-count]')].map(count => ({
          label: count.textContent, expanded: count.closest('button')?.getAttribute('aria-expanded'),
          visible: count.closest('button')?.getClientRects().length,
        })),
        mounted: [...document.querySelectorAll('[data-sidebar-right-session]:not([hidden])')]
          .map(node => node.dataset.sidebarRightSession),
        panel: document.querySelector('[data-subagent-panel]')?.textContent,
      })`);
      return completed(reopened.label);
    }, () => `the selected parent catalog did not reopen after main-view navigation: ${JSON.stringify(reopened)}`);
  });
}
