import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { withHeadlessBrowser } from './file-preview-browser.mjs';

test('shared embedded pages never expose the stock navigation or reserve its column', {
  skip: !process.env.DSHR_TEST_CHROME && 'requires DSHR_TEST_CHROME',
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'dshr-shell-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const client = await readFile(new URL('./sidebar-client.js', import.meta.url), 'utf8');
  await withHeadlessBrowser(process.env.DSHR_TEST_CHROME, root, async ({ evaluate, command }) => {
    // Locked AppFrame sibling order. Only the host style and route effect are under test.
    await evaluate(`
      document.body.innerHTML = '<div id="root"><div style="display:grid;grid-template-columns:240px 1fr 60px">'
        + '<div data-sidebar-mask></div><div id="left"><button data-sidebar-workspace-header style="visibility:visible">Workspaces</button></div>'
        + '<div style="grid-column:2"><div data-global-panel style="display:flex;background:teal"></div></div>'
        + '<div data-rightbar-col><div data-sidebar-right-panel data-sidebar-right-open></div></div>'
        + '<div data-shell-bottom></div><div data-shell-leading></div><div data-side="sidebar"></div></div></div>';
      window.__ModuleLoader__ = { load(module) {
        module.factory(() => ({})).apply({ effect: run => run(), inject() {} });
      }};
      ${client}
    `);
    for (const width of [1120, 440]) {
      await command('Emulation.setDeviceMetricsOverride', { width, height: 640, deviceScaleFactor: 1, mobile: false });
      const screenshot = async () => createHash('sha256')
        .update((await command('Page.captureScreenshot', { format: 'png' })).data, 'base64').digest('hex');
      // Compare the entire solid-color task fixture against an unobstructed viewport.
      await evaluate(`document.body.insertAdjacentHTML('beforeend',
        '<div id="reference" style="position:fixed;inset:0;z-index:999;background:teal"></div>')`);
      const expected = await screenshot();
      await evaluate("document.getElementById('reference').remove()");
      for (const page of ['manager', 'schedules', 'settings', 'sidebar', 'workspace-files', 'session', 'schedules']) {
        const state = await evaluate(`(() => {
          const page = '${page}';
          const panel = document.querySelector('[data-global-panel]');
          document.querySelector('#left').style.position = innerWidth < 600 ? 'absolute' : 'static';
          dispatchEvent(new CustomEvent('dshr:sidebar-select', { detail: { page } }));
          const stale = page === 'schedules' && getComputedStyle(panel).visibility === 'visible';
          panel.innerHTML = page === 'manager' ? '<div data-plugin-panel></div>'
            : page === 'schedules' ? '<div data-testid="task-manager-page" style="flex:1"></div>' : '';
          const target = page === 'manager' || page === 'schedules' ? panel.firstChild
            : document.querySelector('[data-sidebar-right-panel]');
          const rect = target.getBoundingClientRect();
          const leaked = [...document.querySelectorAll('#left, [data-sidebar-workspace-header], [data-sidebar-mask], [data-side], [data-shell-leading]')]
            .some(n => n.getClientRects().length);
          return { leaked, stale, full: rect.x === 0 && rect.width === innerWidth && rect.height === innerHeight
            && getComputedStyle(target).visibility === 'visible', column: getComputedStyle(panel.parentElement).gridColumn };
        })()`);
        assert.equal(state.leaked, false, page);
        assert.equal(state.stale, false, page);
        if (page === 'schedules') assert.equal(await screenshot(), expected, 'task viewport at ' + width);
        if (page === 'session') assert.equal(state.column, '1 / 3');
        else if (page !== 'settings') assert.equal(state.full, true, page);
      }
    }
  });
});
