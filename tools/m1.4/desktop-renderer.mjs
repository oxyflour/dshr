import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const signal = AbortSignal.timeout(85_000);


export async function until(check) {
  while (!signal.aborted) {
    const value = await check();
    if (value) return value;
    await delay(35);
  }
  throw new Error(`Original Desktop timed out waiting for renderer`, { cause: signal.reason });
}

async function connect(endpoint) {
  const url = new URL(endpoint);
  assert.equal(url.protocol, 'ws:');
  assert.equal(url.hostname, '127.0.0.1');
  const socket = new WebSocket(url);
  await once(socket, 'open', { signal });
  const closed = new AbortController();
  socket.addEventListener('close', () => closed.abort(), { once: true });
  const connected = AbortSignal.any([signal, closed.signal]);
  let id = 0;
  async function command(method, params) {
    const request = ++id;
    socket.send(JSON.stringify({ id: request, method, params }));
    for (;;) {
      const answer = JSON.parse((await once(socket, 'message', { signal: connected }))[0].data);
      if (answer.id !== request) continue;
      assert.ok(!answer.error, answer.error?.message);
      return answer.result;
    }
  }
  return {
    command,
    async evaluate(expression) {
      const result = await command('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
      assert.ok(!result.exceptionDetails, result.exceptionDetails?.exception?.description ?? result.exceptionDetails?.text);
      return result.result.value;
    },
    close: () => socket.close(),
  };
}

export async function openDesktop(profile) {
  const port = await until(async () => (await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')).split(/\r?\n/u)[0]);
  assert.match(port, /^\d+$/u);
  return until(async () => {
    const response = await fetch(`http://127.0.0.1:${port}/json/list`, { signal }).catch(() => null);
    if (!response) return null;
    const targets = (await response.json()).filter(target => target.type === 'page' && target.webSocketDebuggerUrl);
    for (const target of targets) {
      // A welcome window can disappear between target enumeration and evaluation.
      let page;
      try {
        page = await connect(target.webSocketDebuggerUrl);
        const mode = await page.evaluate(`Boolean(globalThis.__ModuleLoader__) ? 'workspace' : Boolean(globalThis.dshWelcome?.skip) ? 'welcome' : 'pending'`);
        if (mode === 'workspace') return page;
        if (mode === 'welcome') await page.evaluate(`setTimeout(() => globalThis.dshWelcome.skip().catch(() => {}), 0); true`);
      } catch (error) {
        if (error.name !== 'AbortError' || signal.aborted) throw error;
      }
      page?.close();
    }
    return null;
  });
}

export async function selectConversation(renderer, sessionId) {
  const id = JSON.stringify(sessionId);
  const view = sessionId ? `document.querySelector('[data-conversation-session=' + CSS.escape(${id}) + ']')` : 'true';
  await until(() => renderer.evaluate(`(() => {
    const notice = [...document.querySelectorAll('[role="dialog"]')].find(dialog =>
      /^(预览版说明|Preview Notice)/.test(dialog.textContent.trim()));
    if (notice) {
      [...notice.querySelectorAll('button')].find(button => ['继续','Continue'].includes(button.textContent.trim()) && !button.disabled)?.click();
      return false;
    }
    if (document.getElementById('root')?.inert) return false;
    if (${view}) return true;
    const row = [...document.querySelectorAll('[data-row-key]')].find(element =>
      element.getAttribute('data-row-key') === 'session:' + ${id});
    if (row) {
      if (globalThis.__dshrRenderProbeSelected !== ${id}) {
        globalThis.__dshrRenderProbeSelected = ${id};
        row.click();
      }
      return false;
    }
    const expanded = globalThis.__dshrRenderProbeExpanded ??= new WeakSet();
    for (const group of document.querySelectorAll('[role="treeitem"][aria-expanded="false"]')) {
      if (expanded.has(group)) continue;
      expanded.add(group);
      group.click();
    }
    return false;
  })()`));
}
