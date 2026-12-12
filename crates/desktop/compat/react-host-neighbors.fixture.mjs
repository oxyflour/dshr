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
  'permission-presets': '715f1458576d4ec5de2fd8c83528588fa7eff84bb63e452441f904bf29f1c349',
  goal: 'e32166e094a2d14ba24aff5aff39aabc26b86c67b5de5f803b84fab000ab1544',
  attachment: 'e7b05941d172c5096a34be7a90a119b52c53dcb6669d4e0a18f6b1177293e254',
});
const trigger = host.load({ 'model-selection': '48ccaabb92a3b40ac88ad42b2e1695057381ee53047da7d7b9bd04045040a96e', 'input-trigger': '72a40f4943f62446a77573290080210ff5e35a04a96fc6620edb91513a6e6a43' },
  { services: { '@deepseek-ai/cordis': { Service: class {} } } });
for (const [name, client] of trigger) clients.set(name, client);
const menu = jobMenu(host);
clients.set('jobs', host.load({ jobs: '7aaa256aa34ce182db29ea4966478cc16f1dba98aa21fe322cc448987a9a7bfb' }, {
  services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: menu.render, jsxs: menu.render } },
  components: { MenuSurface: menu.MenuSurface },
}).get('jobs'));
const pages = host.load({
  'settings-general': 'fedff90d17d58c0b9deff2f24cbf891e2f133e3da7fbc134fc067fd602dd299a',
  'plugin-manager': 'd61e67486dcbdcd5a26096f830a6a76844424cea2ac9b4cdd196ba038946339a',
}, {
  components: { ConnectionIndicator: () => null, useModalLayer: () => {} },
});
for (const [name, client] of pages) clients.set(name, client);
const scenes = hostScenes(React, clients, createSlots, host.emit);
const navigation = registerSidebarNavigation(host, createLocale(),
  operation => host.emit(host.current, 'action', { operation }),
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
