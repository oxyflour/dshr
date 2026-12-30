import { createInterface } from 'node:readline';
import * as React from 'react';
import { createReactHost, createSlots, createLocale, createSnapshotStore } from './react-host.mjs';
import { registerSidebarNavigation } from './react-sidebar-navigation.mjs';
import { jobMenu } from './react-job-list.mjs';
import { skillClientDigest } from './react-skill.mjs';
import { hostScenes } from './react-host-scenes.mjs';

process.noAsar = true;
const host = createReactHost(process.argv[2], message => process.stdout.write(JSON.stringify(message) + '\n'));
const clients = host.load({
  skill: skillClientDigest,
  'permission-presets': 'fdf6b1f718b0a83bf26ef4abf3bbf019968bd62a2552993aa2f4323c68a2cd60',
  goal: '9fb805f9cabaa48493928d536b4ea125656992ba404a3d417cdee9f29fc36d4f',
  attachment: '1fb4c5468ce5859112516969abeb679c575aa8ae899df8891e775f11fa92036e',
});
const trigger = host.load({ 'model-selection': 'd218636acc56e81a8f1062cc0bcf46611970138640949adf6878adeb52adc363', 'input-trigger': '63e0a84552065b369aa25d40c97edaed89ee37db85a50c6e5a36164dec94fd66' },
  { services: { '@deepseek-ai/cordis': { Service: class {} } } });
for (const [name, client] of trigger) clients.set(name, client);
const menu = jobMenu(host);
clients.set('jobs', host.load({ jobs: '79f836df004a2843f5f86d265cce4d429172808a1ad5e040ec6873d2c8b66b2b' }, {
  services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: menu.render, jsxs: menu.render } },
  components: { MenuSurface: menu.MenuSurface },
}).get('jobs'));
const pages = host.load({
  'settings-general': '2eefc721bfb3404ccbdc93d9611aa419640897673eb42714cbb0248a5fe98ce9',
  'plugin-manager': '01fd3ab4efacefa2b5ee26cb81bcf930d5dfeb818414395327611114177fe3bf',
}, {
  components: { ConnectionIndicator: () => null, useModalLayer: () => {} },
});
for (const [name, client] of pages) clients.set(name, client);
const emitOrInvoke = (view, kind, fields) => kind === 'action'
  ? host.invoke(view, 'workspace', 'action', fields)
  : host.emit(view, kind, fields);
const scenes = hostScenes(React, clients, createSlots, emitOrInvoke);
const navigation = registerSidebarNavigation(host, createLocale(),
  operation => host.invoke(host.current, 'workspace', 'action', { operation }),
  { descriptor: { name: 'sidebar.panellist', id: 'schedules', label: '自动化任务' }, component: () => null },
  createSnapshotStore([]));
scenes.sidebar = () => navigation({ sidebarNavigation: { start: true, width: 250, plugins: true, schedules: true } });

host.document.head.appendChild({ textContent: `
  .testScope { --test-width: 31px; --test-color: #012345 }
  .testButton { width:var(--test-width); color:var(--test-color); min-width:20px; max-width:min(100%,360px) }
  .testButton.on.selected { height:26px }
  .testButton.on.selected:hover { color:#123456 }
` });
// No plugin callbacks beyond the observed events. Exercise the same DOM
// dispatch used by every loaded Client, including a captured outside release.
scenes.controls = function Controls({ view }) {
  const record = event => host.emit(view, 'received', { type: event.type, target: event.target.id });
  React.useLayoutEffect(() => {
    const key = event => { if (event.key === 'Escape') record({ type: 'document', target: event.target }); };
    host.document.addEventListener('keydown', key);
    return () => host.document.removeEventListener('keydown', key);
  }, []);
  return host.jsx('div', {
    className: 'testScope',
    onKeyDownCapture: event => { if (event.shiftKey) event.preventDefault(); },
    onPointerDownCapture: event => event.target.setPointerCapture(event.pointerId),
    onPointerUp: record, onPointerMove: record,
    children: ['first', 'second', 'disabled'].map(label => host.jsx('div', {
      className: 'selected testButton on',
      onKeyDown: event => { if (label === 'first' && event.key === 'Escape') event.stopPropagation(); },
      role: 'treeitem', 'aria-label': label, 'aria-disabled': label === 'disabled', onClick: record,
    }, label)),
  });
};

const input = createInterface({ input: process.stdin });
input.on('line', line => {
  try {
    const message = JSON.parse(line);
    if (message.kind === 'show') {
      const view = host.open(message);
      host.mount(view, React.createElement(scenes[message.surface], { view }));
    } else if (host.current) {
      host.dispatch(host.current, message);
    }
  } catch (error) {
    host.error(error);
  }
});
input.on('close', host.close);
