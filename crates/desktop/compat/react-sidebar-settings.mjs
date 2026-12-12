import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';

export const sidebarSettingsSeat = 'sidebar.settings';
const noop = () => {};
const empty = [];

export function registerSidebarSettings(host, locale) {
  const { jsx } = host;
  const slots = createSlots([sidebarSettingsSeat]);
  const settings = React.createContext(null);
  const catalog = createSnapshotStore(empty);

  function SettingsTrigger({ original }) {
    const { enabled, open } = React.useContext(settings);
    return jsx('button', { ...original, disabled: !enabled, 'aria-expanded': open,
      title: open ? undefined : original['aria-label'],
      style: { ...original.style, fullWidth: true, flexGrow: false, height: 44, padding: [6],
        justifyContent: 'flex-start', alignItems: 'center',
        hoverColor: host.token('--dsw-alias-interactive-bg-hover') },
      children: jsx('span', { 'aria-hidden': true, style: {
        width: 24, height: 24, radius: 12, flexNone: true,
        flexDirection: 'row', alignItems: 'center', justifyContent: 'center',
        backgroundColor: host.token('--dsw-alias-bg-skeleton'), color: host.token('--dsw-alias-label-tertiary'),
      }, children: jsx(host.primitives.IconUserOutlineMedium, { size: 16 }) }),
    });
  }

  function render(tag, props, key) {
    if (tag === 'button' && props.className?.split(/\s+/).includes('AnXs9G_trigger')) {
      return jsx(SettingsTrigger, { original: props }, key);
    }
    if (tag === 'div' && props.className?.split(/\s+/).includes('AnXs9G_triggerRow')) {
      return jsx(tag, { ...props, 'data-dshr-seat': sidebarSettingsSeat,
        style: { ...props.style, fullWidth: true, margin: [0] } }, key);
    }
    return jsx(tag, props, key);
  }

  const client = host.load({
    'settings-general': 'fedff90d17d58c0b9deff2f24cbf891e2f133e3da7fbc134fc067fd602dd299a',
  }, {
    components: { ConnectionIndicator: () => null },
    services: {
      'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    },
  }).get('settings-general');
  const connection = { state: createSnapshotStore(undefined), reconnect: noop };
  client.apply({
    slots, locale, shortcuts: { catalog, register: () => noop },
    remote: { $host: { isLoopback: false } },
    // Only the launcher belongs to this host. The opened settings surface
    // continues to own its category, updates, and modal state.
    remoteAccess: { whenAccess: (action, run) => action === 'settings/describe' ? run() : noop },
    get: name => name === 'connection' ? connection : undefined,
    effect: (run, label) => label === 'ui-settings-general: dictionaries' ? run() : noop,
  });

  const entry = slots.get(sidebarSettingsSeat);
  const hooks = entry.descriptor.inject().hooks;
  const t = locale.bind(entry.descriptor.locale);
  const renderSlot = (name, _props, options) => {
    if (name === 'settings.launcher') return options.fallback;
    return null;
  };

  return function renderSidebarSettings(view, snapshot) {
    const state = snapshot.sidebarSettings;
    if (!state) return null;
    const open = () => {
      const current = view.state.getSnapshot().sidebarSettings;
      if (current?.enabled && !current.open) host.emit(view, 'action', { operation: 'openDesktopSettings' });
    };
    return jsx(settings.Provider, { value: state, children: jsx(entry.component, {
      wide: true, t, renderSlot,
      useStore: select => select({ open: false }),
      actions: { open, openSection: open, close: noop },
      useSessions: select => select(snapshot.sessions),
      useShortcuts: select => select(hooks.shortcuts.getSnapshot()),
      useSections: select => select(empty),
      useOnboardingSteps: select => select(empty),
      useDesktopUpdate: select => select(hooks.desktopUpdate.getSnapshot()),
      useConnectionState: select => select(connection.state.getSnapshot()),
    }) });
  };
}
