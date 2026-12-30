import * as React from 'react';
import { platform as hostOs } from './react-assets.mjs';
import { normalizeBinding, presentBinding } from 'dshr:shortcut-protocol';
import { createClientContext, Service } from './react-client-context.mjs';
import { createSlots, createSnapshotStore } from './react-host.mjs';
import { bindClientHooks } from './react-state.mjs';
import { requireDesktopDependency } from './react-work-docks.mjs';

export const sidebarRightSeat = 'sidebar.right';
export const dockkitClientDigest = 'ce20b4de122875df5006011ae79e38589503ffc9ae457dd2f2c596e00a4d3b9a';
export const sidebarRightClientDigest = '1e1ae80578cf6ebd83818ae4213bde1fbd943546aeb99c9b0c7118cd5d1f8a69';
export const sidebarFilesClientDigest = 'cec6110cb6f5aa626e7e559b739b07e85cc6ae06f6e619a2273a311f3d6ddd11';
export const sidebarTerminalClientDigest = '0f2b1be92d8fca3ac164ebff570726a8b16a214dba8ff8b059d204a7437d98b2';
export const sidebarBrowserClientDigest = '613100f4ec4802af9883d419e653b89c93a707edeed0548ec4b6885171601ff7';
export const deliverablesClientDigest = '362020858d4239d079babc9975d2ca3540b257035550cdd3b0e5c83fb77700ef';

const noop = () => {};
const unsubscribe = () => noop;
const selectStore = (store, select) => {
  const snap = React.useSyncExternalStore(store.subscribe, store.getSnapshot);
  return typeof select === 'function' ? select(snap) : snap;
};
const hookName = key => 'use' + key[0].toUpperCase() + key.slice(1);
const noContextMenu = () => ({ getTriggerProps: (_target, props = {}) => props });

function createMemoryStorage() {
  const data = new Map();
  return {
    getItem: key => (data.has(key) ? data.get(key) : null),
    setItem: (key, value) => { data.set(String(key), String(value)); },
    removeItem: key => { data.delete(String(key)); },
  };
}

function createWatchStream() {
  let stop;
  const done = new Promise(resolve => { stop = resolve; });
  return {
    async dispose() { stop?.(); },
    async *[Symbol.asyncIterator]() {
      yield { value: { kind: 'ready' }, accept() {} };
      await done;
    },
  };
}

const emptyHookStore = createSnapshotStore(undefined);
function bindKeyedHooks(keyedHooks = {}) {
  const out = {};
  for (const [key, getter] of Object.entries(keyedHooks)) {
    out[hookName(key)] = (itemKey, select) => {
      const store = getter(itemKey) ?? emptyHookStore;
      return selectStore(store, select);
    };
  }
  return out;
}

function decodeSessionFilePath(address) {
  if (typeof address !== 'string' || !address.startsWith('dsh-resource://file/session/')) return undefined;
  const end = address.search(/[?#]/);
  const body = address.slice('dsh-resource://file/session/'.length, end === -1 ? undefined : end);
  const slash = body.indexOf('/');
  if (slash < 0) return undefined;
  const decoded = body.slice(slash + 1).split('/').map(seg => {
    try { return decodeURIComponent(seg); } catch { return seg; }
  }).join('/');
  // Collapse redundant slashes after a Windows drive prefix (e.g. C://dir/file -> C:/dir/file).
  return decoded.replace(/^([A-Za-z]:)\/+/, '$1/');
}

function decodeFileBasename(address) {
  const path = decodeSessionFilePath(address);
  if (!path) return undefined;
  const parts = path.split(/[/\\]/).filter(Boolean);
  return parts[parts.length - 1];
}

function normalizeRpcError(error, fallback) {
  if (error && typeof error === 'object' && typeof error.message === 'string') {
    return { code: typeof error.code === 'string' ? error.code : 'io', message: error.message };
  }
  return { code: 'io', message: error ? String(error) : fallback };
}

const mountedDocumentTabs = new Set();

function leafTabComponent(host, slotName, notify, onDocumentOpen, onDocumentEmpty) {
  const { jsx } = host;
  return function NativeLeafTab({ useTabInfo }) {
    const info = typeof useTabInfo === 'function' ? useTabInfo() : undefined;
    const address = info?.tab?.contentId ?? info?.tab?.address;
    const tabId = info?.tab?.id ?? address ?? slotName;
    const lastSent = React.useRef(undefined);
    React.useEffect(() => {
      if (slotName !== 'sidebar-document') return;
      mountedDocumentTabs.add(tabId);
      return () => {
        mountedDocumentTabs.delete(tabId);
        // Wait a microtask so switching from doc A to doc B does not reset host to files.
        queueMicrotask(() => {
          if (mountedDocumentTabs.size === 0) onDocumentEmpty?.();
        });
      };
    }, [tabId]);
    React.useEffect(() => {
      if (slotName !== 'sidebar-document') return;
      const decoded = decodeSessionFilePath(address);
      if (decoded && decoded !== lastSent.current) {
        lastSent.current = decoded;
        onDocumentOpen?.(decodeFileBasename(address) ?? '');
        notify?.('rightSidebarFile', { name: decoded, dir: false });
      }
    }, [address]);
    return jsx('div', {
      'data-dshr-native-slot': slotName,
      style: { flexDirection: 'column', flexGrow: true, minHeight: 0, heightFraction: 1, fullWidth: true },
    });
  };
}

function registerNativeTabKind(tabs, slots, kind, title, slotName, host, notify, onDocumentOpen, onDocumentEmpty) {
  const id = `dshr:${kind}`;
  const Leaf = leafTabComponent(host, slotName, notify, onDocumentOpen, onDocumentEmpty);
  const extra = kind === 'document' ? {
    patterns: ['dsh-resource://file/[\\s\\S]+'],
    priority: 'fallback',
    canOpen: address => typeof address === 'string' && address.startsWith('dsh-resource://file/session/'),
    title: address => decodeFileBasename(address) || title,
  } : {
    title: () => title,
  };
  tabs.register({
    id,
    kind,
    ...extra,
    singleton: kind !== 'document',
    guide: [],
  });
  slots.register({ name: 'sidebar.right.pane.tab', key: id }, Leaf);
  slots.register({ name: 'sidebar.right.pane.tab.title', key: id }, ({ useTabInfo } = {}) => {
    const info = typeof useTabInfo === 'function' ? useTabInfo() : undefined;
    if (kind === 'document') return decodeFileBasename(info?.tab?.contentId ?? info?.tab?.address) || info?.tab?.title || title;
    return info?.tab?.title || title;
  });
}

export function registerSidebarRight(host, archive, locale, notify, { layoutHost, sessions, shortcutCatalog }) {
  const { jsx } = host;
  const slots = createSlots([
    'rightbar',
    'rightbar.session',
    'conversation.session.header.corner',
    'sidebar.right.pane.tab',
    'sidebar.right.pane.tab.title',
    'sidebar.right.tab.guide',
    'sidebar.right.tab.guide.entry',
    'sidebar.right.tab.guide.actions',
    'sidebar.right.tab.files.actions',
    'sidebar.right.tab.menu.item',
    'sidebar.files.tree',
    'sidebar.files.navigator',
    'sidebar.files.navigator.toggle',
    'sidebar.chat.conversation',
    'contextMenu.icon',
    'contextMenu.content',
    'conversation.session.header.actions',
    'conversation.chat.turnTail',
    'tool.call.toolview',
  ]);
  const currentSession = createSnapshotStore({ key: undefined });
  const terminalState = createSnapshotStore({ shells: [], tabs: [], current: null });
  const browserState = createSnapshotStore({ url: '', browsing: false });
  const panelInfoStore = layoutHost.layout?.panelInfo ?? createSnapshotStore({ activePanelId: null, sidebarCollapsed: false, rightbarOpen: false, rightbarFullscreen: false });
  const themeState = createSnapshotStore({
    active: { colorScheme: host.current?.dark ? 'dark' : 'light' },
    fontSizes: { text: 14, code: 13, terminal: 13 },
    fontFamilies: { text: '', code: '', terminal: '' },
  });
  const storage = createMemoryStorage();
  const basePrimitives = host.primitives ?? {};
  const extraComponents = {
    closeTopModal: basePrimitives.closeTopModal ?? noop,
    modalSelector: basePrimitives.modalSelector ?? '[data-shortcut-modal]',
    focusWithoutRing: basePrimitives.focusWithoutRing ?? (el => el?.focus?.()),
    observeComposition: basePrimitives.observeComposition ?? (() => ({ guards: () => false, dispose: noop })),
    GuideArtworkFiles: basePrimitives.GuideArtworkFiles,
    GuideArtworkBrowser: basePrimitives.GuideArtworkBrowser,
    PluginArtworkTerminal: basePrimitives.PluginArtworkTerminal,
    PathLabel: basePrimitives.PathLabel,
    FileTypeIcon: basePrimitives.FileTypeIcon,
    classifyFileType: basePrimitives.classifyFileType,
    ICON_REGULAR_STROKE: basePrimitives.ICON_REGULAR_STROKE ?? 1.5,
    SHIELD_OUTLINE_PATH: basePrimitives.SHIELD_OUTLINE_PATH,
    useContextMenu: noContextMenu,
    ...(basePrimitives.Menu ? {
      Menu: function AnchoredSidebarMenu(props) {
        const id = React.useId();
        const positionAnchor = props?.positionAnchor ?? (React.isValidElement(props?.anchor) ? `sidebar-right-menu:${id}` : undefined);
        const anchorStyle = positionAnchor ? { flexNone: true, ...props?.anchorStyle } : props?.anchorStyle;
        return jsx(basePrimitives.Menu, positionAnchor ? { ...props, positionAnchor, anchorStyle } : props);
      },
    } : {}),
  };

  function interceptRightSidebar(tag, props, key) {
    if (typeof tag !== 'string' || !props) return jsx(tag, props, key);
    const classes = props.className?.split(/\s+/) ?? [];
    const has = cls => classes.some(c => c === cls || c.endsWith('_' + cls.slice(cls.indexOf('_') + 1)));
    let nextProps = props;
    let style = props.style;
    const selectorAttrs = {};
    for (const attr of [
      'data-sidebar-right-session',
      'data-dockkit-pane',
      'data-dockkit-float',
      'data-dockkit-tab',
      'data-sidebar-right-tab',
      'data-sidebar-right-occurrence',
      'aria-hidden',
    ]) {
      const value = props[attr];
      if (value !== undefined && value !== null && value !== false) {
        selectorAttrs[attr] = String(value);
      }
    }
    if (Object.keys(selectorAttrs).length) {
      nextProps = {
        ...nextProps,
        'data-dshr-selector-attributes': { ...props['data-dshr-selector-attributes'], ...selectorAttrs },
      };
    }

    // Keep only GPUI-slot structural adaptations & semantic slot tags.
    // All standard flex/scroll/size/hidden rules come from upstream CSS via react-css.mjs.
    if (has('acoR2W_panel')) {
      style = {
        ...style,
        position: 'relative', top: null, bottom: null, right: null, left: null, width: null,
        flexDirection: 'column', flexGrow: true, fullWidth: true, heightFraction: 1, minHeight: 0, minWidth: 0, clip: true,
      };
    } else if (has('qBtc6G_tabLayout')) {
      style = { ...style, flexDirection: 'row', flexGrow: true, fullWidth: true, heightFraction: 1, minHeight: 0, minWidth: 0, gridColumns: null };
    } else if (has('qBtc6G_divider')) {
      style = { ...style, width: 4, flexNone: true, heightFraction: 1, backgroundColor: host.token('--dsw-alias-border-l2') };
    } else if (has('qBtc6G_floatingCell')) {
      if (!React.Children.toArray(props.children).some(Boolean)) return null;
    } else if (has('qBtc6G_tabHostBody') || has('qBtc6G_paneBody')) {
      style = { ...style, scroll: false, heightFraction: 1 };
    } else if (has('4EiRdG_page')) {
      nextProps = { ...nextProps, 'data-dshr-seat': 'sidebar.files' };
      style = { ...style, flexDirection: 'column', flexGrow: true, flexNone: false, fullWidth: true, heightFraction: 1, minHeight: 0, minWidth: 0, width: null };
    } else if (has('bZwPEG_viewport')) {
      nextProps = { ...nextProps, 'data-dshr-native-slot': 'sidebar-browser' };
      style = { ...style, fullWidth: true, heightFraction: 1, minHeight: 0, minWidth: 0 };
    }

    if (tag === 'form' && typeof props.onSubmit === 'function') {
      const origSubmit = props.onSubmit;
      const origKeyDown = props.onKeyDown;
      const mapKids = kids => React.Children.map(kids, child => {
        if (!React.isValidElement(child)) return child;
        if (child.type === 'input') {
          const childKeyDown = child.props.onKeyDown;
          return React.cloneElement(child, {
            onKeyDown: event => {
              childKeyDown?.(event);
              if (!event?.defaultPrevented && event?.key === 'Enter' && !event?.nativeEvent?.isComposing) {
                event.preventDefault?.();
                origSubmit({ preventDefault() {} });
              }
            },
          });
        }
        if (child.type === 'button' && child.props.type === 'submit') {
          const childClick = child.props.onClick;
          return React.cloneElement(child, {
            onClick: event => {
              childClick?.(event);
              if (!event?.defaultPrevented) {
                event?.preventDefault?.();
                origSubmit({ preventDefault() {} });
              }
            },
          });
        }
        if (child.props?.children != null) {
          return React.cloneElement(child, { children: mapKids(child.props.children) });
        }
        return child;
      });
      nextProps = {
        ...nextProps,
        children: mapKids(props.children),
        onKeyDown: event => {
          origKeyDown?.(event);
          if (!event?.defaultPrevented && event?.key === 'Enter' && !event?.nativeEvent?.isComposing) {
            event.preventDefault?.();
            origSubmit({ preventDefault() {} });
          }
        },
      };
    }

    if (style !== props.style) nextProps = { ...nextProps, style };
    return jsx(tag, nextProps, key);
  }

  const rightJsxRuntime = { Fragment: React.Fragment, jsx: interceptRightSidebar, jsxs: interceptRightSidebar };
  const zod = requireDesktopDependency(archive, 'zod');
  const dockkitPkg = host.load({
    dockkit: dockkitClientDigest,
  }, {
    services: { 'react/jsx-runtime': rightJsxRuntime },
    components: extraComponents,
    globals: { localStorage: storage },
    windowGlobals: { localStorage: storage },
  }).get('dockkit');

  const docStyle = new Map();
  const rightDoc = Object.create(host.document, {
    defaultView: { value: host.window },
    documentElement: {
      value: {
        dataset: { platform: host.document.documentElement?.dataset?.platform ?? 'win32' },
        style: {
          setProperty: (k, v) => docStyle.set(k, String(v)),
          removeProperty: k => { const p = docStyle.get(k) ?? ''; docStyle.delete(k); return p; },
          getPropertyValue: k => docStyle.get(k) ?? '',
        },
        hasAttribute: name => name === 'data-platform',
      },
    },
    body: { value: host.document.body ?? {} },
  });
  const baseServices = {
    zod,
    '@deepseek-ai/cordis': { Service },
    '@deepseek-ai/dsh-client-ui-dockkit/client': dockkitPkg,
    '@deepseek-ai/dsh-client-ui-dockkit': dockkitPkg,
    'react/jsx-runtime': rightJsxRuntime,
  };

  const mainPkgs = host.load({
    'sidebar-right': sidebarRightClientDigest,
    'sidebar-files': sidebarFilesClientDigest,
    deliverables: deliverablesClientDigest,
  }, {
    services: baseServices,
    components: extraComponents,
    globals: { document: rightDoc, localStorage: storage },
    windowGlobals: { localStorage: storage },
  });

  const createdTerminalTabs = new Set();

  function StockTerminalBody({ useTabInfo, useTerminal, t }) {
    const { tab } = useTabInfo();
    const state = useTerminal(tab.id);
    const params = tab?.navigation?.params ?? tab?.params;
    const shellPath = params?.shellPath;
    const hostOpened = params?.hostOpened === true;
    React.useEffect(() => {
      const session = currentSession.getSnapshot().key ?? '';
      const tabKey = `${session}:${tab.id}`;
      if (hostOpened || createdTerminalTabs.has(tabKey)) return;
      createdTerminalTabs.add(tabKey);
      lastHostKind = 'terminal';
      notify('rightSidebarTerminal', { action: 'create', session, key: tab.id, ...(shellPath ? { path: shellPath } : {}) });
    }, [tab.id, hostOpened, shellPath]);
    return jsx('div', {
      style: { flexDirection: 'column', flexGrow: true, minHeight: 0, fullWidth: true },
      children: [
        state?.error && jsx('p', {
          role: 'alert',
          style: { fontSize: 12, padding: [4, 8], color: host.token('--dsw-alias-state-error-label') },
          children: t ? t('failed', { message: state.error }) : state.error,
        }, 'err'),
        jsx('div', {
          'data-dshr-native-slot': 'sidebar-terminal',
          style: { flexDirection: 'column', flexGrow: true, minHeight: 0, fullWidth: true },
        }, 'screen'),
      ],
    });
  }

  const terminalPkg = host.load({
    'sidebar-terminal': sidebarTerminalClientDigest,
  }, {
    services: baseServices,
    components: extraComponents,
    globals: { document: rightDoc, localStorage: storage },
    windowGlobals: { localStorage: storage },
    asyncModules: {
      './client.terminal.js': () => ({ TerminalBody: StockTerminalBody }),
    },
  }).get('sidebar-terminal');

  const browserPkg = host.load({
    'sidebar-browser': sidebarBrowserClientDigest,
  }, {
    services: baseServices,
    components: extraComponents,
    globals: { document: rightDoc, localStorage: storage },
    windowGlobals: { localStorage: storage },
  }).get('sidebar-browser');

  const emptyConfig = {
    describe: () => createSnapshotStore({ view: undefined }),
    developerTools: { enabled: createSnapshotStore(false) },
  };
  let syncingFromHost = false;
  let lastHostKind = undefined;
  let lastHostDocTitle = undefined;
  const sessionOpened = new Set();
  const clientOpenedDocs = new Set();
  const layoutFacade = {
    ...layoutHost.layout,
    panelInfo: panelInfoStore,
    openRightbar: (track, fullscreen) => {
      layoutHost.layout?.openRightbar?.(track, fullscreen);
      const activeKey = currentSession.getSnapshot().key;
      if (activeKey) sessionOpened.add(activeKey);
      if (!syncingFromHost) notify('rightSidebarLayout', { open: true, fullscreen: Boolean(fullscreen) });
    },
    closeRightbar: () => {
      layoutHost.layout?.closeRightbar?.();
      const activeKey = currentSession.getSnapshot().key;
      // Ignore stock RightbarSeat's initial pre-open expanded=false mount so it
      // never closes the host's active panel before openTabIn runs.
      if (!syncingFromHost && activeKey && sessionOpened.has(activeKey)) {
        sessionOpened.delete(activeKey);
        notify('rightSidebarLayout', { open: false, fullscreen: false });
      }
    },
  };

  const workspaceFiles = {
    list: async (sessionId, location) => {
      const folder = typeof location === 'string' ? location : (location?.path ?? '');
      const res = await host.requestAction(host.current, 'workspaceFiles', {
        action: 'list', session: sessionId, folder,
      });
      if (!res?.ok) return { ok: false, error: normalizeRpcError(res?.error, 'Failed to list files') };
      return {
        ok: true,
        value: {
          entries: (res.entries ?? []).map(entry => ({
            name: entry.name,
            type: entry.type ?? (entry.dir ? 'directory' : 'file'),
            ...(entry.size !== undefined ? { size: entry.size } : {}),
            ...(entry.modifiedAt !== undefined ? { modifiedAt: entry.modifiedAt } : {}),
          })),
          truncated: Boolean(res.truncated),
        },
      };
    },
    search: async (sessionId, locationOrRequest, maybeRequest) => {
      const isLoc = maybeRequest !== undefined && typeof locationOrRequest === 'object' && locationOrRequest !== null && 'path' in locationOrRequest;
      const request = isLoc ? { ...maybeRequest, path: locationOrRequest.path } : (locationOrRequest ?? {});
      const res = await host.requestAction(host.current, 'workspaceFiles', {
        action: 'search', session: sessionId, ...request,
      });
      if (!res?.ok) return { ok: false, error: normalizeRpcError(res?.error, 'Failed to search files') };
      return {
        ok: true,
        value: {
          matches: res.matches ?? [],
          truncated: Boolean(res.truncated),
          incomplete: Boolean(res.incomplete),
        },
      };
    },
    changes: () => createWatchStream(),
  };

  const terminalViews = new Map();
  const buildTerminalState = () => {
    const snap = terminalState.getSnapshot();
    return {
      status: snap.current ? 'ready' : 'idle',
      title: snap.tabs?.find(t => t.id === snap.current)?.name ?? '终端',
      terminalId: snap.current ?? undefined,
      error: snap.error ?? undefined,
      readonly: false,
    };
  };
  const syncTerminalViews = () => {
    const next = buildTerminalState();
    for (const entry of terminalViews.values()) entry.state.set(next);
  };
  terminalState.subscribe(syncTerminalViews);

  const webTerminals = {
    retainTabs: noop,
    view: (sessionId, key) => {
      const id = `${sessionId}:${key}`;
      let model = terminalViews.get(id);
      if (!model) {
        const state = createSnapshotStore(buildTerminalState());
        model = {
          state,
          mount: () => noop,
          connect: () => notify('rightSidebarTerminal', { action: 'create', session: sessionId, key }),
          refresh: noop,
          rename: name => notify('rightSidebarTerminal', { action: 'rename', session: sessionId, id: state.getSnapshot().terminalId, name }),
          write: noop,
          resize: noop,
          acknowledge: noop,
          handBack: noop,
        };
        terminalViews.set(id, model);
      }
      return model;
    },
    close: (_sessionId, id) => notify('rightSidebarTerminal', { action: 'close', id }),
    launchShells: async () => {
      const cached = terminalState.getSnapshot().shells ?? [];
      if (cached.length) return { shells: cached, selectedShell: undefined };
      const session = currentSession.getSnapshot().key;
      const res = await host.requestAction(host.current, 'terminalShells', { session });
      if (!res?.ok) throw new Error(res?.error?.message ?? res?.error ?? 'Failed to list shells');
      const shells = Array.isArray(res.shells) ? res.shells : [];
      return { shells, selectedShell: undefined };
    },
    selectShell: noop,
    isRepresented: () => Boolean(terminalState.getSnapshot().current),
    bind: () => noop,
    boundTerminal: () => terminalState.getSnapshot().current,
    watch: () => noop,
  };

  const shortcutPlatform = hostOs === 'darwin' ? 'macos' : hostOs === 'win32' ? 'windows' : 'linux';
  const shortcutProfile = `desktop:${shortcutPlatform}`;
  const registeredShortcuts = new Map();
  const baseCatalog = shortcutCatalog ?? createSnapshotStore([]);
  const mergedCatalog = createSnapshotStore(baseCatalog.getSnapshot());
  const formatRegisteredShortcut = def => {
    const raw = def?.defaults?.[shortcutProfile];
    if (!raw) return null;
    const binding = normalizeBinding(raw, shortcutPlatform);
    const presented = presentBinding(binding, shortcutPlatform);
    return {
      id: def.id,
      keys: Array.isArray(presented?.keys) ? presented.keys : [],
      aria: presented?.aria ?? '',
      label: typeof def.label === 'function' ? def.label() : def.label,
    };
  };
  const syncMergedCatalog = () => {
    const base = baseCatalog.getSnapshot() ?? [];
    const byId = new Map(base.map(item => [item.id, item]));
    for (const def of registeredShortcuts.values()) {
      if (!def.id || byId.has(def.id)) continue;
      const entry = formatRegisteredShortcut(def);
      if (entry) byId.set(def.id, entry);
    }
    mergedCatalog.set([...byId.values()]);
  };
  baseCatalog.subscribe(syncMergedCatalog);

  const ctx = createClientContext({
    slots,
    locale: { ...locale, ...createSnapshotStore({ active: 'zh', revision: 0 }) },
    layout: layoutFacade,
    uiResponsive: { useMediaQuery: layoutHost.useMediaQuery },
    sessions: {
      list: sessions,
      // SidebarSessionViews indexes viewsByReference by object identity.
      retain: sessionId => ({ sessionId, ready: Promise.resolve(), release: noop, dispose: noop }),
    },
    uiSession: {
      adapter: { current: currentSession },
      sessionStatus: createSnapshotStore(new Map()),
    },
    resources: { pin: () => noop },
    shortcuts: {
      catalog: mergedCatalog,
      register: def => {
        if (!def?.id) return noop;
        registeredShortcuts.set(def.id, def);
        syncMergedCatalog();
        return () => {
          if (registeredShortcuts.get(def.id) === def) {
            registeredShortcuts.delete(def.id);
            syncMergedCatalog();
          }
        };
      },
      closeWindow: async () => {},
    },
    contextMenus: {
      active: createSnapshotStore(null),
      register: () => noop,
    },
    theme: {
      getTheme: () => themeState.getSnapshot(),
      subscribe: themeState.subscribe,
    },
    remote: {
      workspaceFiles,
      session: {},
      $stream: createWatchStream,
      $on: unsubscribe,
    },
    webTerminals,
    uiConversation: {
      get: () => undefined,
      subscribe: unsubscribe,
      events: { register: () => noop },
    },
    configForms: emptyConfig,
  });
  ctx.reflect = { provide: ctx.provide };
  ctx.slots.provideRoot = () => noop;

  ctx.plugin(mainPkgs.get('sidebar-right'));
  const controller = ctx.sidebarRight;
  const tabs = ctx.sidebarRightTabs;
  if (mainPkgs.get('sidebar-files')) ctx.plugin(mainPkgs.get('sidebar-files'));
  if (terminalPkg) ctx.plugin(terminalPkg);
  if (browserPkg) ctx.plugin(browserPkg);
  if (mainPkgs.get('deliverables')) ctx.plugin(mainPkgs.get('deliverables'));

  if (tabs?.register) {
    const activeTabOf = sessionKey => {
      const target = controller?.commandTarget?.(null);
      const list = controller?.tabsIn?.(sessionKey) ?? [];
      return list.find(t => t.id === target?.tabId) ?? list[0];
    };
    const onDocumentOpen = title => {
      const session = currentSession.getSnapshot().key ?? '';
      if (session && title) clientOpenedDocs.add(`${session}\0${title}`);
      lastHostKind = 'document';
      lastHostDocTitle = title;
    };
    const onDocumentEmpty = () => {
      if (!syncingFromHost && lastHostKind === 'document') {
        const session = currentSession.getSnapshot().key ?? '';
        const nextKind = activeTabOf(session)?.kind;
        lastHostKind = nextKind;
        lastHostDocTitle = undefined;
        if (nextKind === 'guide' || nextKind === 'files') {
          notify('rightSidebarLayout', { open: true, activeKind: nextKind });
        } else {
          notify('rightSidebarLayout', { open: true, activeKind: 'clearDocument' });
        }
      }
    };
    registerNativeTabKind(tabs, slots, 'subagent', '子会话', 'sidebar-subagent', host, notify);
    registerNativeTabKind(tabs, slots, 'document', '文档预览', 'sidebar-document', host, notify, onDocumentOpen, onDocumentEmpty);
    registerNativeTabKind(tabs, slots, 'review', '变更评审', 'sidebar-review', host, notify);
  }

  // Session-aware slot runtime for stock ui-sidebar-right / ui-dockkit / tab plugins.
  const SessionContext = React.createContext(undefined);
  const ChildSpecsContext = React.createContext(new Map());
  function SessionProvider({ session, children }) {
    const id = typeof session === 'string' ? session : session?.sessionId;
    return jsx(SessionContext.Provider, { value: id, children });
  }
  const storeInstances = new WeakMap();
  function getStoreInstance(storeDef, sessionId) {
    if (!storeDef?.create) return null;
    let bySession = storeInstances.get(storeDef);
    if (!bySession) {
      bySession = new Map();
      storeInstances.set(storeDef, bySession);
    }
    const key = sessionId ?? '__root__';
    let instance = bySession.get(key);
    if (!instance) {
      instance = storeDef.create(sessionId);
      bySession.set(key, instance);
    }
    return instance;
  }

  function standardProps(sessionId) {
    return {
      sessionId,
      SessionProvider,
      usePanelInfo: select => selectStore(panelInfoStore, select),
      useSessions: select => selectStore(sessions, select),
      useSession: select => select({ subagent: null, cwd: sessions.getSnapshot().byId[sessionId]?.cwd }),
      useProjection: (_key, select) => select ? select(undefined) : undefined,
      useContextMenu: noContextMenu,
      useTheme: select => selectStore(themeState, select),
      useMobile: () => false,
      renderSlot,
      renderSlotChain,
      renderFactorySlot,
      useFactorySlot: (name, fallback) => slots.factory(name)?.component ?? fallback,
    };
  }

  function SlotBoundary({ slotName, entry, ownerProps, options }) {
    const contextSession = React.useContext(SessionContext);
    const parentChildSpecs = React.useContext(ChildSpecsContext);
    const { descriptor, component } = entry;
    const childSpec = slotName ? parentChildSpecs.get(slotName) : undefined;
    const sessionId = descriptor.scope === 'root' ? undefined : contextSession;
    const storeInstance = descriptor.store ? getStoreInstance(descriptor.store, sessionId) : null;
    const actions = storeInstance?.actions;
    const useStore = storeInstance
      ? (select => selectStore(storeInstance, select))
      : undefined;

    const injectedProps = {};
    const std = standardProps(sessionId);
    if (childSpec?.inject?.hooks) {
      for (const [k, factory] of Object.entries(childSpec.inject.hooks)) {
        if (typeof factory === 'function') {
          injectedProps[hookName(k)] = factory(std, options?.hookContext);
        }
      }
    }
    if (typeof descriptor.inject === 'function') {
      const injected = descriptor.inject(sessionId, actions) ?? {};
      const { hooks, keyedHooks, ...rest } = injected;
      Object.assign(injectedProps, rest);
      if (hooks) Object.assign(injectedProps, bindClientHooks(hooks));
      if (keyedHooks) Object.assign(injectedProps, bindKeyedHooks(keyedHooks));
    } else if (descriptor.inject?.hooks) {
      for (const [k, factory] of Object.entries(descriptor.inject.hooks)) {
        if (typeof factory === 'function') {
          injectedProps[hookName(k)] = factory(std, options?.hookContext);
        }
      }
    }

    if (typeof injectedProps.loadUrl === 'function' && typeof injectedProps.goBack === 'function') {
      const origMount = injectedProps.mount;
      const origLoadUrl = injectedProps.loadUrl;
      const origGoBack = injectedProps.goBack;
      const origGoForward = injectedProps.goForward;
      const origReload = injectedProps.reload;
      if (typeof origMount === 'function') {
        injectedProps.mount = req => {
          let hide = noop;
          try {
            const result = origMount(req);
            if (typeof result === 'function') hide = result;
          } catch (_err) {
            // Native WebView2 owns the browser viewport; keep the host panel alive.
          }
          if (lastHostKind !== 'browser') {
            lastHostKind = 'browser';
            notify('rightSidebarLayout', { open: true, activeKind: 'browser' });
          }
          if (req?.initialUrl) notify('rightSidebarBrowser', { action: 'navigate', url: req.initialUrl });
          return hide;
        };
      }
      injectedProps.loadUrl = (tabId, url) => {
        let res;
        try {
          res = origLoadUrl(tabId, url);
        } catch (_err) {
          // Never crash the workspace client if the browser stub throws.
        }
        notify('rightSidebarBrowser', { action: 'navigate', url });
        return res;
      };
      injectedProps.goBack = tabId => {
        const res = origGoBack(tabId);
        notify('rightSidebarBrowser', { action: 'history', direction: -1 });
        return res;
      };
      if (typeof origGoForward === 'function') {
        injectedProps.goForward = tabId => {
          const res = origGoForward(tabId);
          notify('rightSidebarBrowser', { action: 'history', direction: 1 });
          return res;
        };
      }
      if (typeof origReload === 'function') {
        injectedProps.reload = tabId => {
          const res = origReload(tabId);
          notify('rightSidebarBrowser', { action: 'history', direction: 0 });
          return res;
        };
      }
    }

    const t = locale && descriptor.locale ? locale.bind(descriptor.locale) : undefined;
    const rendered = jsx(component, {
      ...std,
      ...(t ? { t } : {}),
      ...(useStore ? { useStore } : {}),
      ...(actions ? { actions } : {}),
      ...injectedProps,
      ...ownerProps,
    });
    const guarded = host.ErrorBoundary
      ? jsx(host.ErrorBoundary, {
        name: `rightbar:${slotName}:${descriptor.id ?? descriptor.key ?? 'default'}`,
        resetKey: `${sessionId ?? ''}\0${descriptor.id ?? descriptor.key ?? ''}`,
        children: rendered,
      })
      : rendered;
    if (descriptor.children && typeof descriptor.children === 'object') {
      const nextSpecs = new Map(parentChildSpecs);
      for (const [childName, spec] of Object.entries(descriptor.children)) {
        nextSpecs.set(childName, spec);
      }
      return jsx(ChildSpecsContext.Provider, { value: nextSpecs, children: guarded });
    }
    return guarded;
  }

  function renderSlot(name, ownerProps = {}, options = {}) {
    const key = options?.entryKey ?? options?.only;
    const entry = slots.get(name, key);
    if (!entry) return options?.fallback ?? null;
    return jsx(SlotBoundary, { slotName: name, entry, ownerProps, options }, `${name}:${key ?? entry.descriptor.id ?? entry.descriptor.key ?? 'default'}`);
  }

  function renderSlotChain(name, ownerProps = {}, options = {}) {
    const entries = slots.entriesOfSlot(name);
    if (!entries.length) return options?.fallback ?? null;
    return entries.map((entry, idx) => jsx(SlotBoundary, { slotName: name, entry, ownerProps, options }, `${name}:${entry.descriptor.key ?? entry.descriptor.id ?? idx}`));
  }

  function renderFactorySlot(name, ownerProps = {}, options = {}) {
    const entry = slots.factory(name);
    if (!entry) return options?.fallback ?? null;
    return jsx(SlotBoundary, { slotName: name, entry, ownerProps, options }, `factory:${name}`);
  }

  const rightbarEntry = slots.get('rightbar');

  function RightbarMount({ state }) {
    const session = state.session ?? undefined;
    const activeKind = state.activeKind ?? 'files';
    const lastSynced = React.useRef('');
    const viewportWidth = host.current?.viewportWidth ?? 1280;
    const width = state.fullscreen ? viewportWidth : Math.min(Math.max(300, Math.round(viewportWidth * 0.45)), Math.round(viewportWidth * 0.7));

    if (currentSession.getSnapshot().key !== session) {
      currentSession.set({ key: session });
    }

    React.useLayoutEffect(() => {
      if (state.terminal) terminalState.set(state.terminal);
      if (state.browser) browserState.set(state.browser);
      themeState.set({
        active: { colorScheme: host.current?.dark ? 'dark' : 'light' },
        fontSizes: { text: 14, code: 13, terminal: 13 },
        fontFamilies: { text: '', code: '', terminal: '' },
      });
    }, [session, state.terminal, state.browser, host.current?.dark]);

    React.useEffect(() => {
      if (!controller?.openTabIn || !session || !state.open) return;
      const docTitle = state.document?.title ?? '';
      const sig = `${session}\0${activeKind}\0${docTitle}`;
      if (lastSynced.current === sig) return;
      const sessionTabs = controller.tabsIn?.(session) ?? [];
      const activeTarget = controller.commandTarget?.(null);
      const current = sessionTabs.find(t => t.id === activeTarget?.tabId) ?? sessionTabs[0];
      if (activeKind === 'terminal') {
        if (sessionTabs.some(t => t.kind === 'terminal')) {
          lastSynced.current = sig;
          lastHostKind = 'terminal';
          lastHostDocTitle = '';
          return;
        }
      } else if (activeKind === 'document') {
        const echoed = clientOpenedDocs.delete(`${session}\0${docTitle}`);
        const hasDocTab = sessionTabs.some(
          t => t.kind === 'document' && decodeFileBasename(t.contentId ?? t.address) === docTitle,
        );
        if (echoed || hasDocTab || (lastHostKind === 'document' && lastHostDocTitle === docTitle)) {
          lastSynced.current = sig;
          return;
        }
      }
      lastSynced.current = sig;
      lastHostKind = activeKind;
      lastHostDocTitle = docTitle;
      if (current?.kind === activeKind && (activeKind !== 'document' || decodeFileBasename(current.contentId ?? current.address) === docTitle)) {
        return;
      }
      syncingFromHost = true;
      try {
        const replaceTab = current?.id;
        if (activeKind === 'guide') {
          controller.openTabIn(session, 'guide');
        } else if (activeKind === 'terminal') {
          controller.openTabIn(session, activeKind, { ...(replaceTab ? { replaceTab } : {}), params: { hostOpened: true } });
        } else {
          controller.openTabIn(session, activeKind, replaceTab ? { replaceTab } : {});
        }
      } catch (error) {
        console.error('sidebarRight sync failed:', error);
      } finally {
        syncingFromHost = false;
      }
    }, [state.open, session, activeKind, state.document?.title]);

    return jsx('div', {
      'data-dshr-seat': sidebarRightSeat,
      style: {
        flexDirection: 'column',
        fullWidth: true,
        heightFraction: 1,
        minHeight: 0,
      },
      children: host.ErrorBoundary
        ? jsx(host.ErrorBoundary, {
          name: 'sidebar.right',
          resetKey: `${session ?? ''}\0${activeKind}`,
          children: renderSlot('rightbar', { width, viewportWidth, canShow: true }),
        })
        : renderSlot('rightbar', { width, viewportWidth, canShow: true }),
    });
  }

  return {
    controller,
    tabs,
    rightbarEntry,
    renderRightbar(view, snapshot) {
      const state = snapshot?.rightSidebar;
      if (!state?.open) {
        sessionOpened.clear();
        clientOpenedDocs.clear();
        return null;
      }
      return jsx(RightbarMount, { state }, 'sidebar-right:' + (state.session ?? 'none'));
    },
    dispose: () => ctx.dispose(),
  };
}
