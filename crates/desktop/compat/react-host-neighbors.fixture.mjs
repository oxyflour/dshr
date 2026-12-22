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
  'permission-presets': '794dda3df2e36361eb961fac12ed02f0a1805ac16c2bff81661a08f1a8962233',
  goal: '9e5a666378d68f1dc4330f175e5974b8a615cd9540559141ca18584150b9c6ca',
  attachment: '1fb4c5468ce5859112516969abeb679c575aa8ae899df8891e775f11fa92036e',
});
const trigger = host.load({ 'model-selection': 'b3e2d7acd1255f644720a0f330bf054f07f2a19f08329d9e42d85d2deff420b9', 'input-trigger': 'b045fa7871c394613c9b62bb2726ea04c65b6b68a0360ce89014060cbc68e208' },
  { services: { '@deepseek-ai/cordis': { Service: class {} } } });
for (const [name, client] of trigger) clients.set(name, client);
const menu = jobMenu(host);
clients.set('jobs', host.load({ jobs: 'f2b6b1af957b757fd1ff61b0f50dddf5202322d42ae5f865c5eab1aec2dc5a30' }, {
  services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: menu.render, jsxs: menu.render } },
  components: { MenuSurface: menu.MenuSurface },
}).get('jobs'));
const pages = host.load({
  'settings-general': '3fcd74dedc83bd1fc866bf1ec92d5ab2dd31a399fda20655c66fcd44a4fda411',
  'plugin-manager': 'c2e985cae66829c2a83b3afd9db8eb50b02f9baab5ba9c2e402d79d66f4cd759',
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
