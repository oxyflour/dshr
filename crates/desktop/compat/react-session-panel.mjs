import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { bindClientHooks } from './react-state.mjs';

export const sessionPanelClientDigest = '01f6e78898bfe6984f2171ffb72a91bb2870d5ff434e832adbf4eb7fccff78d0';
export const sessionPanelAsideSeat = 'conversation.chat.aside';
export const sessionPanelToggleSeat = 'conversation.session.header.utilities';
const noop = () => {};
const selectStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));

export function registerSessionPanel(host, locale, { sessions, workspaces, useMediaQuery: externalMediaQuery }) {
  const { jsx } = host;
  const slots = createSlots([
    sessionPanelToggleSeat,
    sessionPanelAsideSeat,
    'conversation.session.panel.fold',
    'conversation.session.panel.details',
    'conversation.session.panel.section',
    'conversation.session.panel.section.actions',
    'conversation.session.panel.environment.row',
    'conversation.session.panel.activity.icon',
    'conversation.session.panel.activity.item.status',
    'conversation.session.panel.activity.item.details',
    'conversation.session.panel.activity.item.content',
    'conversation.session.panel.activity.item.actions',
  ]);
  const emptyProjection = createSnapshotStore(undefined);
  const hostFacts = createSnapshotStore({ home: '' });
  let activitiesHub;
  // GPUI has no CSS @keyframes/animationend; report reduced motion so stock SessionPanel
  // unmounts <aside> immediately on hide instead of hanging in `phase: 'exit'`.
  const useMediaQuery = query => {
    if (typeof query === 'string' && query.includes('prefers-reduced-motion')) {
      if (query.includes('no-preference')) return false;
      return true;
    }
    return externalMediaQuery ? externalMediaQuery(query) : false;
  };
  let chromeInsets = { left: 0, right: 0 };
  const observers = new Set();
  // Match stock ._2ImnHa_dockProbe threshold: 712 + 32 + 40 + 8 + 300 = 1092 px.
  const DOCK_MIN_MAIN_WIDTH = 1092;
  const fitsDock = () => {
    const viewportWidth = host.current?.viewportWidth ?? 1280;
    return (viewportWidth - chromeInsets.left - chromeInsets.right) >= DOCK_MIN_MAIN_WIDTH;
  };
  const notifyObservers = () => {
    const width = fitsDock() ? 1 : 0;
    for (const obs of observers) obs.emit(width);
  };
  const ctx = createClientContext({
    slots,
    locale: { ...locale, ...createSnapshotStore({ active: 'zh', revision: 0 }) },
    remote: { $host: { home: '' } },
    uiResponsive: { useMediaQuery },
  });
  class SessionPanelResizeObserver {
    constructor(callback) {
      this.callback = callback;
      this.disconnected = false;
      this.elements = new Set();
      this.emit = width => {
        if (this.disconnected) return;
        const entries = [...this.elements].map(target => ({ target, contentRect: { width, height: 0 } }));
        if (entries.length) this.callback(entries);
      };
      this.onResize = () => {
        if (this.disconnected) return;
        this.emit(fitsDock() ? 1 : 0);
      };
      observers.add(this);
      host.window?.addEventListener('resize', this.onResize);
    }
    observe(element) {
      this.elements.add(element);
      queueMicrotask(() => {
        if (!this.disconnected && this.elements.has(element)) {
          this.emit(fitsDock() ? 1 : 0);
        }
      });
    }
    disconnect() {
      this.disconnected = true;
      this.elements.clear();
      observers.delete(this);
      host.window?.removeEventListener('resize', this.onResize);
    }
  }
  const sessionPanelJsx = (tag, props, key) => {
    if (tag === 'aside' && props?.['data-session-panel']) {
      const next = { ...props, 'data-dshr-seat': 'session.panel' };
      if (props['data-session-panel'] === 'overlay') {
        next.style = { ...props.style, width: 280 };
      }
      return jsx(tag, next, key);
    }
    return jsx(tag, props, key);
  };
  const mod = host.load({ 'session-panel': sessionPanelClientDigest }, {
    services: {
      'react/jsx-runtime': { Fragment: React.Fragment, jsx: sessionPanelJsx, jsxs: sessionPanelJsx },
    },
    components: {
      useRowDragPreview: () => ({ clear: () => false, start: noop }),
    },
    globals: {
      ResizeObserver: SessionPanelResizeObserver,
    },
  }).get('session-panel');
  ctx.plugin(mod);
  activitiesHub = ctx.sessionPanelActivities;

  const toggleEntry = slots.get(sessionPanelToggleSeat, 'session-panel');
  const asideEntry = slots.get(sessionPanelAsideSeat);
  const toggleInject = toggleEntry?.descriptor.inject() ?? { hooks: {} };
  const asideInject = asideEntry?.descriptor.inject() ?? { hooks: {} };
  const toggleText = locale.bind(toggleEntry?.descriptor.locale);
  const asideText = locale.bind(asideEntry?.descriptor.locale);
  const noContextMenu = () => ({ getTriggerProps: (_target, props = {}) => props });

  function wrapSlot(name, content) {
    return jsx('div', { 'data-slot': name, style: { contents: true }, children: content });
  }

  function renderNestedSlot(name, owner = {}, options = {}) {
    const boundRenderSlot = owner.sessionId !== undefined
      ? (childName, childOwner = {}, childOptions = {}) =>
        renderNestedSlot(childName, { sessionId: owner.sessionId, ...childOwner }, childOptions)
      : renderNestedSlot;
    if (options.only !== undefined) {
      const entry = slots.get(name, options.only);
      if (!entry) return wrapSlot(name, options.fallback ?? null);
      const injected = entry.descriptor.inject?.() ?? {};
      const { hooks, ...rest } = injected;
      return wrapSlot(name, jsx(entry.component, {
        ...rest,
        ...bindClientHooks(hooks),
        ...owner,
        t: locale.bind(entry.descriptor.locale),
        renderSlot: boundRenderSlot,
        renderFactorySlot: renderNestedFactory,
        useContextMenu: noContextMenu,
        useSessions: select => selectStore(sessions, select),
        useWorkspaces: select => selectStore(workspaces, select),
        useProjection: () => selectStore(emptyProjection, value => value),
        useHost: select => selectStore(hostFacts, select),
        useEnvironments: select => select([]),
        useUnavailableDirectories: select => select(new Set()),
        useRemoteAccess: () => false,
        checkFolders: noop,
      }, entry.descriptor.id));
    }
    const entries = slots.entriesOfSlot(name);
    if (!entries.length) return wrapSlot(name, options.fallback ?? null);
    return wrapSlot(name, entries.map(entry => {
      const injected = entry.descriptor.inject?.() ?? {};
      const { hooks, ...rest } = injected;
      return jsx('div', {
        'data-slot-item': entry.descriptor.id,
        style: { contents: true },
        children: jsx(entry.component, {
          ...rest,
          ...bindClientHooks(hooks),
          ...owner,
          t: locale.bind(entry.descriptor.locale),
          renderSlot: boundRenderSlot,
          renderFactorySlot: renderNestedFactory,
          useContextMenu: noContextMenu,
          useSessions: select => selectStore(sessions, select),
          useWorkspaces: select => selectStore(workspaces, select),
          useProjection: () => selectStore(emptyProjection, value => value),
          useHost: select => selectStore(hostFacts, select),
          useEnvironments: select => select([]),
          useUnavailableDirectories: select => select(new Set()),
          useRemoteAccess: () => false,
          checkFolders: noop,
        }),
      }, entry.descriptor.id);
    }));
  }

  function renderNestedFactory(name, owner = {}) {
    const factory = slots.factory(name);
    if (!factory) return null;
    return jsx(factory.component, { ...owner, renderSlot: renderNestedSlot }, name);
  }

  function Toggle({ session, home }) {
    React.useEffect(() => {
      if (home !== undefined && hostFacts.getSnapshot().home !== home) {
        hostFacts.set({ home });
      }
    }, [home]);
    const renderSlotFor = sessionId => (name, owner = {}, options = {}) =>
      renderNestedSlot(name, { sessionId, ...owner }, options);
    if (!toggleEntry || !session) return null;
    const { hooks, ...actions } = toggleInject;
    return jsx(toggleEntry.component, {
      ...actions,
      ...bindClientHooks(hooks),
      sessionId: session,
      renderSlot: renderSlotFor(session),
      useMediaQuery,
      t: toggleText,
    });
  }

  function Aside({ session, home }) {
    React.useEffect(() => {
      if (home !== undefined && hostFacts.getSnapshot().home !== home) {
        hostFacts.set({ home });
      }
    }, [home]);
    const renderSlotFor = sessionId => (name, owner = {}, options = {}) =>
      renderNestedSlot(name, { sessionId, ...owner }, options);
    if (!asideEntry || !session) return null;
    const { hooks, ...actions } = asideInject;
    return jsx('div', {
      'data-dshr-seat': sessionPanelAsideSeat,
      style: { position: 'absolute', top: 0, right: 0, bottom: 0, flexDirection: 'column', minHeight: 0 },
      children: jsx(asideEntry.component, {
        ...actions,
        ...bindClientHooks(hooks),
        sessionId: session,
        renderSlot: renderSlotFor(session),
        useContextMenu: noContextMenu,
        useMediaQuery,
        t: asideText,
      }),
    });
  }

  return {
    slots,
    activities: activitiesHub,
    updateChromeInsets(left, right) {
      const nextLeft = Number.isFinite(left) ? Math.max(0, left) : 0;
      const nextRight = Number.isFinite(right) ? Math.max(0, right) : 0;
      if (nextLeft !== chromeInsets.left || nextRight !== chromeInsets.right) {
        chromeInsets = { left: nextLeft, right: nextRight };
        notifyObservers();
      }
    },
    registerActivity(source) {
      return activitiesHub ? activitiesHub.register(source) : noop;
    },
    renderToggle: (session, home) => session ? jsx(Toggle, { session, home }, 'session-panel-toggle:' + session) : null,
    renderAside: (session, home) => session ? jsx(Aside, { session, home }, 'session-panel-aside:' + session) : null,
    dispose: () => ctx.dispose(),
  };
}
