import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { inspectDesktopArchive, readDesktopRelease } from '../../../tools/dsh/desktop-asar.mjs';
import { createHash } from 'node:crypto';
import { browserComparisonBindings, bundleHostedClient } from './build-react-approval.mjs';
import { withHeadlessBrowser } from './file-preview-browser.mjs';
import { hostScenes } from './react-host-scenes.mjs';
import { createSlots } from './react-slots.mjs';
import { nodes, startHostedWorker } from './react-test-worker.mjs';

const chrome = process.env.DSHR_TEST_CHROME;
const executable = process.env.DSHR_DESKTOP_DSH || join(process.env.LOCALAPPDATA ?? '',
  'Programs', 'DeepSeek Harness', 'DeepSeek Harness.exe');

async function bootOriginal({ evaluate, eventually }, pilot) {
  const files = inspectDesktopArchive(join(dirname(executable), 'resources', 'app.asar'), archive => {
    if (pilot) {
      const release = readDesktopRelease(archive);
      assert.equal(release.desktop.version, '0.3.0-rc.1', 'app.asar does not match the locked 0.3.0-rc.1 desktop release');
      pilot.baseline = release;
    }
    const read = path => archive.readText('dsh/node_modules/@deepseek-ai/dsh-' + path);
    const assets = archive.list('dsh/node_modules/@deepseek-ai/dsh-web-frontend/dist/assets');
    const vendorJs = assets.find(name => /^vendor-.*\.js$/.test(name));
    const frontendJs = assets.find(name => /^index-.*\.js$/.test(name));
    assert.ok(frontendJs, 'web-frontend index-*.js is missing from app.asar');
    const cssAssets = assets.filter(name => /^(?:vendor|index)-.*\.css$/.test(name))
      .sort((a, b) => (a.startsWith('vendor-') ? -1 : 1) - (b.startsWith('vendor-') ? -1 : 1));
    const hasSplitReact = archive.list('dsh/node_modules/@deepseek-ai').includes('dsh-client-ui-react');
    const preloads = hasSplitReact
      ? [
          'client-ui-react/lib/client.rolldown-runtime.js',
          'client-ui-react/lib/client.react.js',
          'client-ui-react/lib/client.react-jsx-runtime.js',
          'client-ui-react/lib/client.react-dom.js',
          'client-ui-react/lib/client.react-dom-client.js',
          'client-ui-react/lib/client.react-virtual.js',
          'client-ui-react/lib/client.js',
          'client-ui-slots/lib/client.js',
          'client-ui-primitives/lib/client.js',
        ].map(read)
      : [];
    return {
      vendorName: vendorJs ?? null,
      vendor: vendorJs ? read('web-frontend/dist/assets/' + vendorJs) : null,
      frontend: read('web-frontend/dist/assets/' + frontendJs),
      theme: cssAssets.map(name => read('web-frontend/dist/assets/' + name))
        .concat(['base', 'design-platform'].map(name => read('client-ui-theme/src/styles/' + name + '.css'))),
      preloads,
      clients: ['goal', 'attachment', 'skill', 'permission-presets', 'jobs', 'sidebar', 'input-trigger', 'settings-general', 'plugin-manager', 'workspace', 'model-selection', 'approval', 'user-questions', 'conversation', 'plan'].map(name => read('client-ui-' + name + '/lib/client.js')),
    };
  });
  if (pilot) pilot.assetsSha256 = createHash('sha256').update(JSON.stringify(files)).digest('hex');
  // Let the shipped frontend publish its own ReactDOM, runtime and primitives.
  // Keep its application mount pending and render only our isolated plugin scenes.
  const importMap = files.vendor
    ? `const vendor = URL.createObjectURL(new Blob([${JSON.stringify(files.vendor)}], {type: 'text/javascript'}));
    document.head.append(Object.assign(document.createElement('script'), {
      type: 'importmap', textContent: JSON.stringify({ imports: { './${files.vendorName}': vendor } })
    }));`
    : '';
  await evaluate(`document.documentElement.dataset.platform = 'win32';
    document.documentElement.setAttribute('data-windows-titlebar', '');
    document.body.innerHTML = '<div id="root" hidden></div><main></main>';
    // The opaque test document has no persistent profile.
    const memory = new Map();
    Object.defineProperty(window, 'localStorage', { value: {
      getItem: key => memory.get(key) ?? null, setItem: (key, value) => memory.set(key, String(value)),
      removeItem: key => memory.delete(key), clear: () => memory.clear(),
    } });
    globalThis.errors = [];
    addEventListener('error', e => errors.push(e.message));
    globalThis.clients = new Map();
    globalThis.factories = new Map();
    globalThis.chunks = new Map();
    const resolveReq = (baseId, key) => {
      if (key.startsWith('./')) {
        const chunkKey = baseId + ':' + key.slice(2);
        if (chunks.has(chunkKey)) return chunks.get(chunkKey);
      }
      if (key in modules) return modules[key];
      if (key.endsWith('/client') && key.slice(0, -7) in modules) return modules[key.slice(0, -7)];
      if ((key + '/client') in modules) return modules[key + '/client'];
      return modules[key];
    };
    globalThis.__ModuleLoader__ = {
      create({ staticModules }) {
        if (Array.isArray(staticModules)) {
          globalThis.modules = {};
          for (const entry of staticModules) {
            modules[entry.id] = entry.factory(k => modules[k]);
          }
        } else {
          globalThis.modules = staticModules;
        }
        return { manifest: { plugins: [] } };
      },
      load({ id, chunk, factory, provides, meta }) {
        if (meta) {
          for (const sheet of Object.values(meta()?.stylesheets ?? {})) {
            document.head.append(Object.assign(document.createElement('style'), {
              textContent: sheet.text({ asset: assetId => assetId }),
            }));
          }
        }
        const req = key => resolveReq(id, key);
        req.asset = assetId => assetId;
        req.async = () => Promise.reject(new Error('unused async ' + id));
        const mod = factory(req);
        if (chunk) {
          chunks.set(id + ':' + chunk, mod);
          return;
        }
        if (provides) {
          for (const [k, provider] of Object.entries(provides)) {
            modules[k] = provider(req);
          }
        }
        modules[id] = mod;
        modules[id + '/client'] = mod;
        const name = id.split('client-ui-')[1];
        if (name) {
          factories.set(name, factory);
          clients.set(name, mod);
        }
      }
    };
    document.head.append(Object.assign(document.createElement('base'), { href: 'https://dsh.invalid/' }));
    ${importMap}
    const script = document.createElement('script');
    script.type = 'module';
    script.textContent = ${JSON.stringify(files.frontend)};
    document.head.append(script); void 0`);
  await eventually(() => evaluate('!!globalThis.modules || errors.length'), 'DSH frontend did not register ReactDOM');
  assert.deepEqual(await evaluate('errors'), []);
  for (const text of files.theme) {
    await evaluate(`document.head.append(Object.assign(document.createElement("style"), { textContent: ${JSON.stringify(text)} }))`);
  }
  await evaluate(`document.head.append(Object.assign(document.createElement("style"), { textContent: "*{transition:none!important;animation:none!important}" }))`);
  for (const preload of files.preloads) await evaluate(preload);
  for (const client of files.clients) await evaluate(client);
  await evaluate(await browserComparisonBindings());
  await evaluate(`const events = [];
    const stock = stockBindings(clients, event => events.push(event));
    const scenes = (${hostScenes})(modules.react, clients, (${createSlots}), (_, kind, fields) => events.push({ kind, ...fields }));
    const mount = modules['react-dom/client'].createRoot(document.querySelector('main'));
    const show = (name, dark, snapshot, message) => {
      events.length = 0;
      const anchor = document.querySelector('main');
      anchor.style.width = name === 'sessions' ? '250px' : (innerWidth - 200) + 'px';
      anchor.style.position = 'relative';
      anchor.style.top = ['slash', 'reference', 'model'].includes(name) ? '280px' : '0';
      document.body.toggleAttribute('data-ds-dark-theme', dark);
      modules['react-dom'].flushSync(() => mount.render(stock(name, message) ?? modules.react.createElement(scenes[name], { key: name + dark, snapshot })));
    };
    const button = label => [...document.querySelectorAll('main button')].find(el => el.ariaLabel === label);
    const rgba = value => {
      const [r,g,b,a=1] = value.match(/[\\d.]+/g).map(Number);
      return r * 16777216 + g * 65536 + b * 256 + Math.round(a * 255);
    };
    const measure = el => {
      const { width, height, x, y } = el.getBoundingClientRect(), style = getComputedStyle(el);
      return { width, height, x, y, color: rgba(style.color), background: rgba(style.backgroundColor),
        corners: [style.borderTopLeftRadius, style.borderTopRightRadius, style.borderBottomRightRadius,
          style.borderBottomLeftRadius].map(parseFloat), radius: parseFloat(style.borderRadius), alignItems: style.alignItems.replace(/^flow-/, 'flex-'), justifyContent: style.justifyContent };
    }; void 0`);
}

export async function compareHost(t, pilot = null) {
  assert.ok(chrome, 'DSHR_TEST_CHROME is required');
  const started = performance.now();
  const samples = [];
  const root = await mkdtemp(join(tmpdir(), 'dshr-host-parity-'));
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 3 }));
  const worker = join(root, 'worker.cjs');
  await bundleHostedClient('react-host-neighbors.fixture.mjs', worker);
  const fixture = startHostedWorker(t, undefined, worker);
  const composer = pilot ? null : startHostedWorker(t, 'composer');
  const workers = pilot ? {} : { sessions: startHostedWorker(t, 'workspace'),
    approval: startHostedWorker(t, 'approval'), questions: startHostedWorker(t, 'questions'),
    todos: composer, queue: composer };
  const { send, next, find, close } = fixture;
  const snapshot = {
    canNavigate: true, selected: 'a', expanded: { root: true }, archivedFilter: 'default', statuses: [],
    sessions: { phase: 'ready', ids: ['a', 'b'], projectionsBySession: {},
      byId: Object.fromEntries(['a', 'b'].map((id, index) => [id, {
        id, title: 'Session ' + id.toUpperCase(), retainedBy: { mainView: index === 0 ? 1 : 0 },
        cwd: 'C:/workspace', updatedAt: Date.now() - index * 120000, blank: false,
      }])) },
    workspaces: { phase: 'ready', state: 'ready', items: [{
      workspaceId: 'root', title: 'Workspace Alpha', path: 'C:/workspace', sessionIds: ['a', 'b'],
    }], pinnedSessionIds: [], archivedSessionIds: [] },
  };
  await withHeadlessBrowser(chrome, root, async browser => {
    const { evaluate, command, eventually } = browser;
    if (pilot) {
      pilot.viewport = [960, 640];
      pilot.theme = 'light';
      await command('Emulation.setDeviceMetricsOverride', {
        width: pilot.viewport[0], height: pilot.viewport[1], deviceScaleFactor: pilot.scale, mobile: false,
      });
      pilot.browserScale = await evaluate('devicePixelRatio');
    }
    await bootOriginal(browser, pilot);
    // Measure the locked input bar CSS independently of the GPUI wrapper.
    const barInsets = await evaluate(`(() => {
      const bar = document.createElement('div');
      bar.className = 'an3WzG_body';
      bar.innerHTML = '<div class="GRgSLq_root"><div class="GRgSLq_card"></div><div class="GRgSLq_dock"></div></div>';
      document.body.append(bar);
      const root = bar.firstChild, card = root.firstChild, dock = root.lastChild;
      const measure = () => [root.getBoundingClientRect().bottom - card.getBoundingClientRect().bottom,
        root.getBoundingClientRect().bottom - dock.getBoundingClientRect().bottom];
      const empty = measure();
      dock.innerHTML = '<div style="height:24px;width:10px"></div>';
      const populated = measure();
      root.classList.add('GRgSLq_hero');
      dock.replaceChildren();
      const hero = root.getBoundingClientRect().bottom - card.getBoundingClientRect().bottom;
      bar.remove();
      return { empty, populated, hero };
    })()`);
    assert.deepEqual(barInsets, { empty: [30, 4], populated: [32, 4], hero: 0 });
    if (pilot) Object.assign(pilot, { barInsets, setupMs: Math.round(performance.now() - started) });
    let serial = 0;
    const compareScene = async (surface, dark, viewport) => {
      const begin = performance.now();
      const { send, next: read } = workers[surface] ?? fixture;
      const next = async predicate => {
        let timer;
        try {
          return await Promise.race([read(predicate), new Promise((_, reject) => {
            timer = setTimeout(() => reject(new Error(title + ' missing Worker response: ' + predicate)),
              pilot && serial === 1 ? 30000 : 5000);
          })]);
        } finally { clearTimeout(timer); }
      };
      const data = { uploads: {}, attachments: [], canAcceptDrop: false };
      if (surface === 'todos') data.todos = [{ content: 'Inspect fixture', status: 'in_progress' }];
      if (surface === 'queue') data.queue = { pending: [], running: true, mutable: true,
        rows: [{ id: 'q1', source: { kind: 'user', rpcId: 'request1' }, content: [{ type: 'text', text: 'Original text' }] }] };
      const message = { kind: 'show', serial: ++serial, surface, dark,
        viewportWidth: viewport[0], containerWidth: viewport[0] - 200, session: 'test',
        snapshot: surface === 'sessions' ? snapshot : data };
      if (surface === 'approval') Object.assign(message, { callId: 'call', tool: 'write', reason: 'Approve write?' });
      if (surface === 'questions') message.request = { callId: 'q', keyed: false,
        questions: [{ id: 'items', question: 'Which items?', multiSelect: true,
          options: [{ label: 'Alpha' }, { label: 'Beta' }] }] };
      const title = surface + (dark ? ' dark' : ' light');
      const event = (node, event, fields) => send({ kind: 'event', serial, id: node.id, event, ...fields });
      const frame = predicate => next(m => m.serial === serial && m.tree && predicate(m.tree));
      const action = async (operation, fields = {}) => {
        await eventually(() => evaluate('events.length > 0'), title + ' has no ReactDOM action');
        const expected = { operation, kind: 'action', ...fields };
        assert.deepEqual(await evaluate('events.shift()'), expected);
        assert.deepEqual(await next(m => m.kind === 'invoke'), {
          kind: 'invoke', serial, service: 'workspace', method: 'action', params: { operation, ...fields },
        });
      };
      const click = async selector => {
        const rect = await evaluate(`measure(${selector})`);
        for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
          await command('Input.dispatchMouseEvent', { type, x: rect.x + rect.width / 2, y: rect.y + rect.height / 2,
            ...(type === 'mouseMoved' ? {} : { button: 'left', clickCount: 1 }) });
        }
      };
      const key = async (key, code) => {
        for (const type of ['keyDown', 'keyUp']) {
          await command('Input.dispatchKeyEvent', { type, key, code: key, windowsVirtualKeyCode: code });
        }
      };
      const probes = [];
      const probe = async (node, selector, keys) => {
        assert.ok(node, title + ' missing ' + selector);
        const reference = await evaluate(`measure(${selector})`);
        for (const name of keys) {
          assert.equal(node.style[name], reference[name], title + ' ' + selector + ' ' + name);
        }
        probes.push({ id: node.id, ...reference });
      };
      await command('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 });
      await evaluate(`show('${surface}', ${dark}, ${JSON.stringify(message.snapshot)}, ${JSON.stringify(message)})`);
      send(message);
      const initial = await frame(tree => nodes(tree).some(n => n.role === 'button'));
      if (pilot && serial === 1) pilot.firstFrameMs = Math.round(performance.now() - started);
      const all = nodes(initial.tree);
      const buttons = all.filter(n => n.role === 'button');
      const trigger = buttons[0];
      const first = 'document.querySelector("main button")';
      const portal = tree => nodes(tree).find(n => n.portal);
      let tree = initial.tree;
      let width = viewport[0] - 200;
      switch (surface) {
        case 'model': {
          await click(first);
          event(trigger, 'click');
          const pane = 'document.querySelector("[role=menuitem]")';
          const opening = await frame(t => nodes(t).some(n => n.domRole === 'menuitem'));
          const opener = nodes(opening.tree).find(n => n.domRole === 'menuitem');
          await click(pane);
          event(opener, 'click');
          const choices = await frame(t => nodes(t).some(n => n.text === 'Second'));
          tree = nodes(choices.tree).find(n => n.domRole === 'menu');
          const menu = 'document.querySelector("[role=menu]")';
          const rows = menu + '.querySelectorAll("[role=menuitemradio]")';
          width = await evaluate(menu + '.getBoundingClientRect().width');
          const options = nodes(tree).filter(n => n.domRole === 'menuitemradio');
          assert.equal(options.length, 2);
          for (const [index, option] of options.entries()) {
            const item = rows + '[' + index + ']';
            await probe(option, item, ['radius', 'alignItems']);
            const label = option.children.find(child => child.style?.flexGrow);
            await probe(label, item + '.querySelector("[class*=_optionCopy]")', []);
            await probe(label.children[0], item + '.querySelector("[class*=_modelName]")', []);
            assert.equal(Boolean(option.selected), await evaluate(item + '.ariaChecked === "true"'));
          }
          await click(rows + '[1]');
          event(options[1], 'click');
          await action('selectModel', { selection: { provider: 'demo', model: 'second' } });
          await eventually(() => evaluate(first + '.textContent.includes("Second")'), title + ' unchanged');
          await frame(t => !portal(t) && nodes(t).some(n => n.text === 'Second'));
          break;
        }
        case 'approval': {
          const actions = 'document.querySelectorAll("main button")';
          assert.equal(buttons.length, 2);
          tree = all.find(n => buttons.every(b => n.children.includes(b)));
          for (const [index, button] of buttons.entries()) {
            await probe(button, actions + '[' + index + ']', ['height', 'radius', 'color', 'alignItems']);
            assert.equal(button.style.backgroundColor ?? 0, probes.at(-1).background);
          }
          await click(actions + '[1]');
          event(buttons[1], 'click');
          await eventually(() => evaluate("events.some(e=>e.params?.decision==='allowed-once')"), title + ' decision missing');
          const decision = await next(m => m.kind === 'invoke' && m.service === 'approval' && m.method === 'decision');
          assert.deepEqual(decision, { ...await evaluate('events.shift()'), serial });
          break;
        }
        case 'questions': {
          const options = buttons.filter(n => n.domRole === 'checkbox');
          const rows = 'document.querySelectorAll("main [role=checkbox]")';
          assert.equal(options.length, 2);
          tree = all.find(n => options.every(b => n.children.some(c => c.children.includes(b))));
          width = await evaluate(rows + '[0].parentElement.parentElement.getBoundingClientRect().width');
          for (const [i, option] of options.entries()) await probe(option, rows + '[' + i + ']', ['alignItems']);
          await click(rows + '[0]');
          event(options[0], 'click');
          const draft = await next(m => m.kind === 'invoke' && m.service === 'questions' && m.method === 'draft' && m.params.progress.drafts[0]?.selected?.length);
          assert.deepEqual(draft.params.progress.drafts[0].selected, ['Alpha']);
          await eventually(() => evaluate("events.some(e=>e.params?.progress?.drafts[0]?.selected[0]==='Alpha')"), title + ' draft missing');
          assert.deepEqual(draft.params.progress, await evaluate('events.find(e=>e.params?.progress?.drafts[0]?.selected.length).params.progress'));
          await evaluate('events.length=0');
          break;
        }
        case 'todos': {
          tree = all.find(n => n.seat === 'todos');
          await probe(trigger, first, ['alignItems']);
          await probe(nodes(trigger).find(n => n.svg), first + '.querySelector("svg")', ['width', 'height']);
          await click(first);
          event(trigger, 'click');
          const status = async label => {
            await eventually(() => evaluate(`!!document.querySelector('main [role=img][aria-label="${label}"]')`), title + ' missing ' + label);
            await frame(t => nodes(t).some(n => n.domRole === 'img' && n.label === label));
          };
          await status('进行中');
          data.todos[0].status = 'completed';
          send({ kind: 'update', serial, snapshot: data });
          await evaluate(`show('todos', ${dark}, null, ${JSON.stringify(message)})`);
          await status('已完成');
          break;
        }
        case 'queue': {
          tree = all.find(n => n.seat === 'queue');
          for (const button of buttons) {
            await probe(button, 'button(' + JSON.stringify(button.label) + ')', ['height', 'width', 'color', 'radius']);
          }
          const edit = 'button("编辑排队消息")';
          await click(edit);
          event(buttons.find(n => n.label === '编辑排队消息'), 'click');
          const editing = await frame(t => nodes(t).some(n => n.input?.value === 'Original text'));
          const editor = nodes(editing.tree).find(n => n.input?.value === 'Original text');
          await evaluate("document.querySelector('main textarea').select()");
          await command('Input.insertText', { text: 'Changed text' });
          event(editor, 'change', { value: 'Changed text' });
          await frame(t => nodes(t).some(n => n.input?.value === 'Changed text'));
          await click('button("保存排队消息")');
          event(editor, 'key', { key: 'Enter' });
          await eventually(() => evaluate("events.some(e=>e.kind==='invoke'&&e.service==='composer'&&e.method==='queue')"), title + ' missing save');
          const saved = await next(m => m.kind === 'invoke' && m.service === 'composer' && m.method === 'queue');
          const browserSaved = await evaluate("events.find(e=>e.kind==='invoke'&&e.service==='composer'&&e.method==='queue')");
          await evaluate('events.length=0');
          assert.deepEqual({ service: saved.service, method: saved.method, params: saved.params },
            { service: browserSaved.service, method: browserSaved.method, params: browserSaved.params });
          assert.deepEqual(saved.params.action, { kind: 'edit', content: [{ type: 'text', text: 'Changed text' }] });
          send({ kind: 'reply', serial, request: saved.request, result: { ok: true } });
          break;
        }
        case 'sessions': {
          const rows = all.filter(n => n.domRole === 'treeitem');
          assert.equal(rows.length, 3);
          const selector = 'document.querySelectorAll("main [role=treeitem]")';
          tree = all.find(n => n.children.length === 3 && n.children.every(child => rows.some(row => child.children.includes(row))));
          assert.ok(tree);
          width = await evaluate(selector + '[0].parentElement.parentElement.getBoundingClientRect().width');
          for (const [index, row] of rows.entries()) {
            const item = selector + '[' + index + ']';
            await probe(row, item, ['height', 'radius', 'alignItems', 'color']);
            assert.equal(Boolean(row.selected), await evaluate(item + '.ariaSelected === "true"'));
            assert.equal(row.style.backgroundColor ?? 0, probes.at(-1).background);
            if (index) {
              const label = 'Session ' + (index === 1 ? 'A' : 'B');
              assert.ok(nodes(row).some(n => n.text === label));
              assert.ok(await evaluate(item + '.textContent.startsWith("' + label + '")'));
            }
          }
          // Compare the original session row with GPUI-local hover descriptors.
          const resting = selector + '[2].querySelector("[class*=\\"_rowResting\\"]")';
          const shown = () => evaluate('getComputedStyle(' + resting + ').display !== "none"');
          const rowB = rows[2];
          assert.equal(rowB.style.hoverDisplaySource, true);
          assert(!rowB.pointerEvents?.includes('pointerEnter'));
          const actionBtn = nodes(rowB).find(n => n.label === '会话“Session B”的操作');
          assert.ok(actionBtn);
          const actionsWrap = nodes(rowB).find(n => n.children.includes(actionBtn));
          assert.deepEqual(actionsWrap.style.hoverDisplay, { source: rowB.id, showWhenHovered: true });
          const restingWrap = nodes(rowB).find(n => n.style?.hoverDisplay?.source === rowB.id
            && n.style.hoverDisplay.showWhenHovered === false);
          assert.ok(restingWrap);
          assert.equal(await shown(), true);
          const rect = await evaluate('measure(' + selector + '[2])');
          await command('Input.dispatchMouseEvent', { type: 'mouseMoved', x: rect.x + 12, y: rect.y + rect.height / 2 });
          await eventually(async () => !(await shown()), title + ' resting content did not hide');
          await command('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 });
          await eventually(shown, title + ' resting content did not return');
          await click(selector + '[2]');
          event(rows[2], 'click');
          await action('openSession', { id: 'b' });
          const updated = structuredClone(snapshot);
          updated.selected = 'b';
          updated.sessions.byId.a.retainedBy.mainView = 0;
          updated.sessions.byId.b.retainedBy.mainView = 1;
          send({ kind: 'update', serial, snapshot: updated });
          await evaluate(`show('sessions', ${dark}, ${JSON.stringify(updated)})`);
          await eventually(() => evaluate(selector + '[2].ariaSelected === "true" && ' + selector + '[1].ariaSelected !== "true"'), title + ' failed to switch');
          await frame(t => {
            const selected = nodes(t).filter(n => n.domRole === 'treeitem' && n.selected);
            return selected.length === 1 && nodes(selected[0]).some(n => n.text === 'Session B');
          });
          break;
        }
        case 'settings': {
          const nav = 'document.querySelector("[role=dialog] nav")';
          const items = nav + '.querySelectorAll("button")';
          tree = all.find(n => n.tag === 'nav');
          width = await evaluate(nav + '.getBoundingClientRect().width');
          const cells = nodes(tree).filter(n => n.tag === 'button');
          assert.equal(cells.length, 2);
          for (const [index, cell] of cells.entries()) {
            const item = items + '[' + index + ']';
            await probe(cell, item, ['height', 'radius', 'color', 'alignItems']);
            assert.equal(cell.style.backgroundColor ?? 0, probes.at(-1).background);
            assert.equal(cell.selected, await evaluate(item + '.ariaCurrent === "true"'));
            await probe(nodes(cell).find(n => n.svg), item + '.querySelector("svg")', ['width', 'height']);
          }
          await click(items + '[1]');
          event(cells[1], 'click');
          await action('models');
          await eventually(() => evaluate(items + '[1].ariaCurrent === "true"'), title + ' category unchanged');
          await frame(t => nodes(t).some(n => n.selected && nodes(n).some(c => c.text === '模型')));
          break;
        }
        case 'plugins': {
          const toolbar = 'document.querySelector("[data-plugin-toolbar]")';
          const refresh = toolbar + '.querySelector("button")';
          const target = buttons.find(n => n.label === '刷新');
          tree = all.find(n => n.children.includes(target));
          width = await evaluate(toolbar + '.getBoundingClientRect().width');
          await probe(target, refresh, ['height', 'radius', 'color', 'alignItems']);
          await probe(nodes(target).find(n => n.svg), refresh + '.querySelector("svg")', ['width', 'height']);
          const add = buttons.find(n => n.label === '添加插件');
          const more = buttons.find(n => n.label === '选择添加插件方式');
          await probe(add, toolbar + '.querySelectorAll("button")[1]', ['height', 'color', 'alignItems']);
          await probe(more, toolbar + '.querySelectorAll("button")[2]', ['width', 'height', 'color']);
          for (const [i, button] of [add, more].entries()) {
            const corners = [0, 1, 2, 3].map(j => button.style.corners?.[j] ?? button.style.radius);
            assert.deepEqual(corners, probes.at(i - 2).corners, title + ' split button corners');
          }
          await click(refresh);
          event(target, 'click');
          await action('refresh');
          await eventually(() => evaluate(refresh + '.disabled && ' + refresh + '.ariaBusy === "true"'), title + ' did not start refresh');
          await frame(t => nodes(t).some(n => n.label === '刷新' && n.disabled));
          break;
        }
        case 'slash':
        case 'reference': {
          const options = buttons.filter(n => n.domRole === 'option');
          assert.equal(options.length, 2);
          const menu = 'document.querySelector("[data-trigger-menu]")';
          const row = menu + '.querySelectorAll("[role=option]")';
          await probe(tree, menu, ['radius']);
          for (const [index, option] of options.entries()) {
            const selector = row + '[' + index + ']';
            await probe(option, selector, ['radius', 'color', 'alignItems']);
            assert.equal(Boolean(option.selected), await evaluate(`${selector}.ariaSelected === 'true'`));
          }
          if (surface === 'reference') {
            await probe(nodes(options[1]).find(n => n.svg), row + '[1].querySelector("svg")', ['width', 'height']);
          }
          await click(row + '[1]');
          event(options[1], 'mouseDown');
          await action(surface === 'slash' ? 'command/model' : 'reference/alpha.txt');
          break;
        }
        case 'sidebar': {
          const start = buttons.find(n => nodes(n).some(c => c.text === '新会话'));
          const selector = '[...document.querySelectorAll("main button")].find(el => el.textContent === "新会话")';
          await probe(start, selector, ['radius', 'height', 'color', 'alignItems']);
          await probe(nodes(start).find(n => n.svg), selector + '.querySelector("svg")', ['width', 'height']);
          await click(selector);
          event(start, 'click');
          await action('startSidebarSession');
          width = 250; // 250px sidebar including stock 12px horizontal padding.
          break;
        }
        case 'skill': {
          const row = 'document.querySelector("main [role=button]")';
          await probe(trigger, row, ['height', 'color', 'alignItems']);
          await probe(nodes(trigger).find(n => n.svg), row + '.querySelector("svg")', ['width', 'height']);
          await click(row);
          event(trigger, 'click');
          await eventually(() => evaluate(`document.querySelector('main pre')?.textContent.includes('Skill details')`),
            title + ' failed to expand');
          await frame(t => nodes(t).some(n => n.text === 'Skill details'));
          await click(row);
          event(trigger, 'click');
          await eventually(() => evaluate("!document.querySelector('main pre')"), title + ' failed to fold');
          await frame(t => !nodes(t).some(n => n.text === 'Skill details'));
          break;
        }
        case 'permission': {
          await click(first);
          event(trigger, 'click');
          const menu = 'document.querySelector("[role=menu]")';
          await eventually(() => evaluate(`!!${menu}`), title + ' failed to open');
          tree = portal((await frame(portal)).tree);
          await probe(tree, menu, ['radius']);
          const options = nodes(tree).filter(n => n.domRole === 'menuitemradio');
          assert.equal(options.length, 2);
          for (const [index, option] of options.entries()) {
            const selector = menu + '.querySelectorAll("button")[' + index + ']';
            await probe(option, selector, ['radius', 'color', 'alignItems']);
            const icons = await evaluate(`${selector}.querySelectorAll("svg").length`);
            assert.equal(nodes(option).filter(n => n.svg).length, icons);
            assert.equal(Boolean(option.selected), icons === 2);
          }
          await click(menu + '.querySelectorAll("button")[1]');
          event(options[1], 'click');
          await action('read-only');
          await eventually(() => evaluate(`!${menu} && ${first}.textContent === 'Read'`), title + ' did not select');
          await frame(t => !portal(t) && nodes(t).some(n => n.text === 'Read'));
          break;
        }
        case 'jobs': {
          await evaluate(`${first}.focus()`);
          await key('ArrowDown', 40);
          event(trigger, 'key', { key: 'ArrowDown' });
          const menu = 'document.querySelector("ul")?.parentElement';
          await eventually(() => evaluate(`!!${menu}`), title + ' failed to open');
          tree = portal((await frame(portal)).tree);
          await probe(tree, menu, ['width', 'radius']);
          const rows = nodes(tree).filter(n => n.tag === 'button');
          assert.equal(rows.length, 2);
          for (const [index, row] of rows.entries()) {
            await probe(row, menu + '.querySelectorAll("button")[' + index + ']', ['color', 'radius', 'alignItems']);
          }
          await key('Escape', 27);
          event(rows[0], 'key', { key: 'Escape' });
          await eventually(() => evaluate(`!${menu} && document.activeElement === ${first}`), title + ' failed to restore focus');
          await next(m => m.kind === 'focus' && m.id === trigger.id && m.serial === serial);
          await frame(t => !portal(t));
          break;
        }
      }
      samples.push({ surface, dark, viewport, tree, probes, width });
      if (pilot) pilot.sceneMs[surface] = Math.round(performance.now() - begin);
    };
    if (pilot) {
      for (const surface of ['sidebar', 'slash', 'permission']) {
        await compareScene(surface, false, pilot.viewport);
        assert.deepEqual(await evaluate('errors'), []);
      }
      return;
    }
    for (const viewport of [[960, 640], [720, 560]]) {
      await command('Emulation.setDeviceMetricsOverride', {
        width: viewport[0], height: viewport[1], deviceScaleFactor: 1, mobile: false,
      });
      for (const dark of [false, true]) {
        for (const surface of ['model', 'approval', 'questions', 'todos', 'queue', 'sessions', 'settings', 'plugins', 'slash', 'reference', 'sidebar', 'permission', 'skill']) await compareScene(surface, dark, viewport);
        for (const [surface, label, after] of [
          ['goal', 'action.pause', 'action.resume'],
          ['attachments', 'file.retry:error.txt', 'file.remove:error.txt'],
        ]) {
          await command('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 });
          await evaluate(`show('${surface}', ${dark})`);
          const selector = `button('${label}')`;
          const rect = await evaluate(`measure(${selector})`);
          const original = surface === 'goal' ? rect : await evaluate(`measure(${selector}.parentElement)`);
          send({ kind: 'show', surface, serial: ++serial, dark });
          const control = (frame, name) => frame.serial === serial && find(frame, n => n.label === name && n.tag === 'button');
          const frame = await next(f => control(f, label));
          const target = control(frame, label);
          const box = surface === 'goal' ? target : nodes(frame.tree).find(n => n.children.includes(target));
          const probes = [{ id: box.id, ...original }];
          if (surface === 'goal') {
            const icon = nodes(target).find(n => n.svg);
            assert.ok(icon);
            probes.push({ id: icon.id, ...await evaluate(`measure(${selector}.querySelector('svg'))`) });
          }
          samples.push({ surface, dark, viewport, tree: frame.tree, probes, width: viewport[0] - 200 });
          const properties = ['width', 'height', 'radius', 'alignItems'];
          if (surface === 'goal') properties.push('color', 'justifyContent');
          else assert.equal(box.style.backgroundColor, original.background);
          for (const key of properties) {
            assert.equal(box.style[key], original[key], `${surface} dark=${dark} ${key}`);
          }
          const point = { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
          await command('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point });
          if (surface === 'goal') {
            const hover = await evaluate(`measure(${selector})`);
            assert.notEqual(hover.background, original.background);
            assert.equal(target.style.hoverColor, hover.background);
            assert.equal(target.style.hoverTextColor, hover.color);
            await evaluate(`${selector}.focus()`);
            for (const type of ['keyDown', 'keyUp']) {
              await command('Input.dispatchKeyEvent', { type, key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: type === 'keyDown' ? '\r' : '' });
            }
            send({ kind: 'event', serial, id: target.id, event: 'key', key: 'Enter' });
          } else {
            for (const type of ['mousePressed', 'mouseReleased']) {
              await command('Input.dispatchMouseEvent', { type, ...point, button: 'left', clickCount: 1 });
            }
            send({ kind: 'event', serial, id: target.id, event: 'click' });
          }
          await eventually(() => evaluate(`events.length && !!button('${after}')`), label + ' failed in ReactDOM');
          const action = await evaluate('events.shift()');
          const reply = await next(m => m.kind === action.kind);
          assert.deepEqual(reply, { ...action, serial });
          await next(f => control(f, after));
        }
      }
      assert.deepEqual(await evaluate('errors'), []);
    }
  }, undefined, pilot ? 90000 : undefined);
  for (const worker of new Set(Object.values(workers))) await worker.close();
  await close();
  return samples;
}

// The hidden GPUI test consumes both the original measurements and the exact
// worker trees in one run. No screenshots or machine-specific golden files.
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const cleanup = new AsyncDisposableStack();
  try {
    const timer = setTimeout(() => { throw new Error('Host comparison timed out'); }, 60000);
    cleanup.defer(() => clearTimeout(timer));
    const samples = await compareHost({ after: fn => cleanup.defer(fn) });
    process.stdout.write(JSON.stringify(samples));
  } finally {
    await cleanup.disposeAsync();
  }
}
