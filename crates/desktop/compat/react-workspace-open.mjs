import * as React from 'react';
import { createSnapshotStore } from './react-host.mjs';

const directorySeat = 'sidebar.right.tab.files.actions';
const iconRoute = 'open-in-app/icon/';
export const workspaceOpenSeat = 'workspace.open-in-app';
export const openInAppDigest = 'e3c23896dc9d71ef42c1585fcb51f0c2be400858e0a80ec1d1adddd48b8a3883';

export function registerWorkspaceOpen(host, ctx, notify) {
  const { jsx } = host;
  const choice = createSnapshotStore('');
  let state = { apps: [], icons: [], enabled: false };
  let request = 0;
  const pending = new Map();
  const fetch = async (route, init) => {
    if (route === 'open-in-app/apps' && state.enabled) {
      return { ok: true, json: async () => ({ apps: state.apps }) };
    }
    if (route !== 'open-in-app/open' || init?.method !== 'POST' || !state.enabled || !host.current) {
      return { ok: false };
    }
    const { app, path } = JSON.parse(init.body);
    if (!state.apps.includes(app) || typeof path !== 'string') return { ok: false };
    const id = ++request;
    return new Promise(resolve => {
      pending.set(id, resolve);
      notify('launchApp', { request: id, app, path });
    });
  };
  const libraries = host.load({ 'open-in-app': openInAppDigest }, {
    globals: { fetch },
    services: {
      '@deepseek-ai/dsh-client-store': { createSnapshotStore(initial, options) {
        if (options?.persist?.name !== 'dsh.open-in-app.choice') return createSnapshotStore(initial);
        return { ...choice, set(app) {
          choice.set(app);
          notify('rememberApp', { app });
        } };
      } },
    },
    components: { Menu: props => jsx(host.primitives.Menu, { ...props, positionAnchor: workspaceOpenSeat }) },
  });
  libraries.get('open-in-app').apply(ctx);
  const entry = ctx.slots.get(directorySeat);
  const { hooks, ...actions } = entry.descriptor.inject();
  const t = ctx.locale.bind(entry.descriptor.locale);
  const use = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
  const iconUrl = id => state.icons.includes(id) ? 'dshr-open-in-app:' + id : null;

  function DirectoryControl({ path }) {
    return jsx(entry.component, {
      ...actions, t, absolutePath: path, iconUrl,
      useOpenInAppApps: select => use(hooks.openInAppApps, select),
      useOpenInAppChoice: select => use(hooks.openInAppChoice, select),
      useOpenInAppLaunch: select => use(hooks.openInAppLaunch, select),
      useShortcuts: select => use(ctx.shortcuts.catalog, select),
    });
  }
  return {
    render(snapshot) {
      const path = snapshot.sessions.byId[snapshot.selected]?.cwd;
      return snapshot.appOpen?.enabled && path
        ? jsx('div', { 'data-dshr-seat': workspaceOpenSeat, style: { flexNone: true },
          children: jsx(DirectoryControl, { path }, snapshot.selected) }, workspaceOpenSeat)
        : null;
    },
    icon(icon) {
      if (!icon?.src?.startsWith(iconRoute)) return icon;
      return { ...icon, src: iconUrl(icon.src.slice(iconRoute.length)) };
    },
    update(next) {
      state = next ?? { apps: [], icons: [], enabled: false };
      hooks.openInAppApps.set(state.enabled ? state.apps : []);
      choice.set(state.preferred ?? '');
    },
    result({ request, ok }) {
      const done = pending.get(request);
      pending.delete(request);
      done?.({ ok });
    },
    cancel() {
      for (const done of pending.values()) done({ ok: false });
      pending.clear();
    },
  };
}
