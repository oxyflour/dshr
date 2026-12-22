import * as React from 'react';
import { bindStore, createSlots, createSnapshotStore } from './react-host.mjs';

const headerSeat = 'conversation.session.header.more';
const anchor = 'session-header-more';
const overlay = 'shell.overlay';
const target = 'sessionHeader';
const iconSeat = 'contextMenu.icon';
const noop = () => {};

export function registerSessionHeaderMenu(host, locale, triggerLabel, workspaceIcon) {
  const { jsx } = host;
  const selectStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
  const catalog = createSnapshotStore([]);
  const button = ({ icon, ...props }) => host.menuTrigger({
    ...props, 'data-dshr-seat': headerSeat,
    style: { ...props.style, anchorName: anchor, flexNone: true,
      color: host.token('--dsw-alias-label-secondary') },
    children: icon,
  }, { iconOnly: true });
  const libraries = host.load({
    'context-menu': '0e2fbd7c43cd78f0af520c5f06f576b57ee1b2a8f9fd2f082035f38ee6ebbd1b',
    export: { name: '@deepseek-ai/dsh-session-log-export',
      digest: 'ad038923eaf42394344c4db02c24c63a9fd51ef22bdfd1c248993449d11a2698' },
  }, {
    services: { '@deepseek-ai/dsh-client-store': {
      createSnapshotStore,
      defineStore: definition => ({ create: () => bindStore(definition, noop, snapshot => ({ ...snapshot })) }),
    } },
    components: {
      Button: button,
      Tooltip: ({ children, label }) => React.cloneElement(children, {
        title: children.props['aria-expanded'] ? undefined : label,
      }),
      Menu: props => jsx(host.primitives.Menu, { ...props, positionAnchor: anchor }),
      MENU_TRANSITION_MS: { prepare: 0, replace: 0, dismiss: 0 },
    },
  });
  const workspaceLabel = locale.bind('workspace');

  function open(view) {
    const header = createSnapshotStore(null);
    const slots = createSlots([overlay, iconSeat]);
    const exportSlots = createSlots([iconSeat]);
    const ctx = {
      slots: { ...slots, provideRoot: noop }, locale, shortcuts: { catalog },
      provide(name, service) { this[name] = service; },
      effect(run) {
        const dispose = run();
        if (typeof dispose === 'function') view.disposers.push(dispose);
        return dispose ?? noop;
      },
      on: noop,
    };
    libraries.get('context-menu').apply(ctx);
    const menus = ctx.contextMenus;
    const current = session => host.current === view && header.getSnapshot()?.session === session;
    const run = (session, action) => {
      if (current(session)) host.invoke(view, 'workspace', 'action', { operation: 'sessionHeaderAction', session, action });
    };

    menus.register({
      id: 'dshr.session-header', target, order: 0, observe: () => [header],
      resolve({ sessionId }) {
        if (!current(sessionId)) return [];
        const { rename, fork, pin, archive, archived, pinned, plugins } = header.getSnapshot();
        const item = (id, label, key, enabled) => ({
          id, label, icon: { key }, disabled: !enabled, run: () => run(sessionId, id),
        });
        return [
          rename && item('rename', workspaceLabel('rename'), 'workspace.rename', rename),
          fork != null && item('fork', workspaceLabel('menu.fork'), 'workspace.fork', fork),
          pin != null && item(pinned ? 'unpin' : 'pin', workspaceLabel(pinned ? 'menu.unpinSession' : 'menu.pinSession'),
            pinned ? 'workspace.unpin' : 'workspace.pin', pin),
          archive != null && item(archived ? 'unarchive' : 'archive',
            workspaceLabel(archived ? 'menu.unarchiveSession' : 'menu.archiveSession'),
            archived ? 'workspace.unarchive' : 'workspace.archive', archive),
          item('plugins', '会话插件', 'dshr.session-plugins', plugins),
        ].filter(Boolean);
      },
    });

    const exportActions = { copy: 'copyMarkdown', download: 'downloadLog', feedback: 'feedback' };
    libraries.get('export').apply({
      ...ctx,
      slots: exportSlots,
      inject: (_, register) => register(ctx),
      contextMenus: {
        register(contribution) {
          return menus.register({
            ...contribution, observe: () => [header],
            resolve(owner) {
              const session = owner.sessionId;
              if (!current(session)) return [];
              const state = header.getSnapshot();
              const feedback = contribution.id.endsWith('.feedback');
              if (feedback ? !state.feedback : state.export == null) return [];
              return contribution.resolve(owner).map(item => ({ ...item,
                disabled: feedback ? false : !state.export,
                run: () => run(session, exportActions[item.id]),
              }));
            },
          });
        },
      },
    });

    const trigger = slots.factory('contextMenu.button');
    const { hooks: buttonHooks, toggle } = trigger.descriptor.inject();
    const surface = slots.get(overlay, 'context-menu');
    const state = surface.descriptor.store.create();
    const { hooks: { catalog: shortcuts }, ...surfaceProps } = surface.descriptor.inject();
    const renderSlot = (name, { icon }, { entryKey }) => {
      if (name !== iconSeat) return null;
      if (entryKey === 'dshr.session-plugins') return jsx(host.primitives.IconSparkleRegular, {});
      const iconEntry = exportSlots.get(name, entryKey);
      return iconEntry ? jsx(iconEntry.component, { icon }) : workspaceIcon(entryKey, icon);
    };
    return {
      update(snapshot) {
        const previous = header.getSnapshot();
        if (previous?.session !== snapshot?.session) menus.close();
        if (JSON.stringify(previous) !== JSON.stringify(snapshot)) header.set(snapshot ?? null);
      },
      render(snapshot) {
        if (!snapshot) return null;
        const session = snapshot.session;
        return [
          jsx(trigger.component, {
            target: { kind: target, value: { sessionId: session } },
            label: triggerLabel, size: 'sm',
            useOpener: select => selectStore(buttonHooks.opener, select),
            useRegisteredKinds: select => selectStore(buttonHooks.registeredKinds, select),
            toggle: (...args) => { if (current(session)) toggle(...args); },
          }, `header-menu:${session}`),
          jsx(surface.component, {
            ...surfaceProps, renderSlot, actions: state.actions,
            useStore: select => state.useStore(value => select(
              value.target && value.target.value.sessionId !== session ? { ...value, target: null, items: [] } : value)),
            useCatalog: select => selectStore(shortcuts, select), t: locale.bind(surface.descriptor.locale),
          }, `header-menu-overlay:${session}`),
        ];
      },
    };
  }
  return { open };
}
