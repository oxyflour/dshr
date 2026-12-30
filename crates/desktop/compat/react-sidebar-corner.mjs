import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { requireDesktopDependency } from './react-work-docks.mjs';

export const sidebarCornerSeat = 'conversation.session.header.corner';
const noop = () => {};

export function registerSidebarCorner(host, archive, locale) {
  const { jsx } = host;
  const slots = createSlots([sidebarCornerSeat]);
  const shortcuts = createSnapshotStore([]);

  function Button(props) {
    const corner = host.current?.state.getSnapshot().sidebarCorner;
    return host.menuTrigger({ ...props, 'data-dshr-seat': sidebarCornerSeat,
      disabled: props.disabled || !corner?.enabled,
    }, { iconOnly: true });
  }

  const libraries = host.load({
    'sidebar-right': '1e1ae80578cf6ebd83818ae4213bde1fbd943546aeb99c9b0c7118cd5d1f8a69',
  }, {
    components: {
      Button,
      Tooltip: ({ children, label }) => React.cloneElement(children, { title: label }),
    },
    services: { zod: requireDesktopDependency(archive, 'zod'), '@deepseek-ai/dsh-client-ui-dockkit': {} },
  });
  libraries.get('sidebar-right').apply({
    slots, locale, shortcuts: { catalog: shortcuts }, reflect: { provide: () => noop },
    effect(run, label) {
      // The session sidebar owns tab layout and retention. Mount its corner
      // contribution without creating a second layout or shortcut controller.
      if (label === 'ui-sidebar-right: dictionaries' || label === 'ui-sidebar-right: seats and shipped tab type') {
        return run() ?? noop;
      }
      return noop;
    },
  });
  const entry = slots.get(sidebarCornerSeat);
  const { hooks } = entry.descriptor.inject();
  const t = locale.bind(entry.descriptor.locale);
  return function renderSidebarCorner(view, corner) {
    if (!corner) return null;
    const { session, expanded } = corner;
    return jsx(entry.component, {
      sessionId: session,
      useMobile: () => false,
      t,
      useShortcuts: select => select(hooks.shortcuts.getSnapshot()),
      useStore: select => select({ bySession: { [session]: { layout: { expanded } } } }),
      actions: {
        setExpanded(id, value) {
          if (value && id === session && view.state.getSnapshot().sidebarCorner === corner && corner.enabled) {
            host.invoke(view, 'workspace', 'action', { operation: 'expandSidebar', session });
          }
        },
      },
    }, 'sidebar-corner');
  };
}
