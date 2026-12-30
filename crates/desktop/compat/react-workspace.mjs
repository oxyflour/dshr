import { bindClientHooks } from './react-state.mjs';
import { createSlotRenderer } from './react-slots.mjs';
import * as React from 'react';
import { batchUpdates, bindStore, createLocale, createSlots, createSnapshotStore } from './react-host.mjs';
import { registerWorkspaceOpen } from './react-workspace-open.mjs';
import { composerWorkspaceAnchor, composerWorkspaceSeat, registerWorkspacePicker } from './react-workspace-picker.mjs';
import { registerSidebarNavigation } from './react-sidebar-navigation.mjs';
import { registerSidebarSettings } from './react-sidebar-settings.mjs';
import { registerSidebarCorner } from './react-sidebar-corner.mjs';
import { registerSessionHeaderMenu } from './react-session-header-menu.mjs';
import { registerSessionPanel } from './react-session-panel.mjs';
import { registerLayout } from './react-layout.mjs';
import { registerSidebarRight } from './react-sidebar-right.mjs';
import { registerSubagentCatalog } from './react-subagent-catalog.mjs';
import { registerJobList } from './react-job-list.mjs';
import { registerScheduleCatalog } from './react-schedule-catalog.mjs';
import { registerBrandFrame } from './react-brand-frame.mjs';
import { registerQuotaNotice } from './react-chat-notice.mjs';
import { registerCordisPanel } from './react-cordis-panel.mjs';
import { registerShortcutReference } from './react-shortcut-reference.mjs';
import { workspaceClients } from './react-registry.mjs';

const noop = () => {};
const unsubscribe = () => noop;
const selectStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
const sidebarSeat = 'sidebar.workspaces';
const rowActions = 'sidebar.workspaces.session.row.action';
const contextAnchor = 'workspace-session-menu';
const overlay = 'shell.overlay';
const toastSlot = 'workspace.toast';
const toastFactory = 'workspace.toast.content';
const persistedView = ({ groupBy, orderBy, sessionOrderByAccount }) => ({ groupBy, orderBy,
  sessionOrderByAccount: orderBy === 'manual'
    ? Object.fromEntries(Object.entries(sessionOrderByAccount).sort(([left], [right]) => left.localeCompare(right))) : {} });

function relativeTime(time, now) {
  const seconds = Math.max(0, (now - time) / 1000);
  for (const [unit, size] of [['years', 31536000], ['months', 2592000], ['days', 86400],
    ['hours', 3600], ['minutes', 60]]) {
    if (seconds >= size) return { unit, n: Math.floor(seconds / size) };
  }
  return { unit: 'now', n: 0 };
}

export function createWorkspaceClient(host, archive) {
  const { jsx } = host;
  const locale = createLocale({ fallback: { close: '关闭', cancel: '取消', delete: '删除' } });
  const shortcutReference = registerShortcutReference(host, locale);
  const slots = createSlots([sidebarSeat, rowActions, 'contextMenu.icon', 'sidebar.right.tab.files.actions', overlay, toastSlot,
    composerWorkspaceSeat, `${composerWorkspaceSeat}.directoryFlow`, 'sidebar.workspaces.directoryFlow', 'workspace.picker.directoryFlow']);
  const sessions = createSnapshotStore({ ids: [], byId: {}, projectionsBySession: {} });
  const workspaces = createSnapshotStore({ items: [], pinnedSessionIds: [], archivedSessionIds: [] });
  const definitions = [];
  const menu = createSnapshotStore(null);
  const notify = (operation, fields = {}) => {
    const view = host.current;
    if (view) host.invoke(view, 'workspace', 'action', { operation, ...fields });
  };
  async function* search(params, signal) {
    const query = typeof params === 'string' ? params : (params?.query ?? '');
    const result = await host.invokeRequest(host.current, 'workspace', 'search', { query }, { signal });
    if (signal?.aborted) return;
    if (result?.ok) {
      yield { type: 'matches', items: result.items ?? [] };
      yield { type: 'done', available: true, complete: true, hasMore: Boolean(result.hasMore) };
      return;
    }
    yield { type: 'done', available: false, complete: true, hasMore: false };
  }
  const permits = (id, action) => {
    const view = host.current?.state.getSnapshot();
    if (!view?.canNavigate) return false;
    const session = sessions.getSnapshot().byId[id];
    if (!session || session.blank) return false;
    if (action === 'session/rename' || action === 'session/fork') return view.selected === id && !session.archived;
    if (action === 'workspace/insertSessionBefore') return !session.archived;
    return ['workspace/pinSession', 'workspace/unpinSession', 'workspace/archiveSession', 'workspace/unarchiveSession']
      .includes(action);
  };
  const permitsWorkspace = (id, action) => {
    const view = host.current?.state.getSnapshot();
    if (!view?.canNavigate) return false;
    if (!workspaces.getSnapshot().items.some(item => item.workspaceId === id)) return false;
    return ['workspace/rename', 'workspace/delete', 'workspace/archiveAllSessions', 'session/create',
      'workspace/insertBefore'].includes(action);
  };
  const workspaceMutation = async (operation, fields) => {
    const result = await host.requestAction(host.current, operation, fields);
    if (!result?.ok) throw new Error(result?.error || '工作区操作失败。');
    return result;
  };
  const workspacesService = {
    list: workspaces,
    environments: createSnapshotStore([]),
    unavailableDirectories: createSnapshotStore(new Set()),
    checkResources: noop,
    create: async ({ path }) => workspaces.getSnapshot().items.find(item => item.path === path) ?? { workspaceId: path },
    rename: async (id, title) => workspaceMutation('renameWorkspace', { id, title }),
    delete: async id => workspaceMutation('deleteWorkspace', { id }),
    archiveAllSessions: async id => {
      const result = await host.requestAction(host.current, 'archiveAllWorkspaceSessions', { id });
      if (result?.ok) return result.archived ?? [];
      const error = new Error(result?.error || '归档失败，请稍后重试');
      if (result?.code) {
        error.name = 'WorkspaceArchiveError';
        error.rpcError = { code: result.code, details: { sessions: result.sessions ?? [] } };
      }
      throw error;
    },
    pinSession: async id => notify('pin', { id }),
    unpinSession: async id => notify('unpin', { id }),
    archiveSession: async id => notify('archive', { id }),
    unarchiveSession: async id => {
      const notice = host.current?.noticeAction;
      if (notice?.sessionId === id) notify('undoArchiveNotice', { id, seq: notice.seq });
      else notify('unarchive', { id });
    },
    insertBefore: async (id, before) => notify('insertWorkspace', { id, before }),
  };
  const ctx = {
    sessions: { list: sessions, searchResultLimit: 20 },
    uiSession: { sessionStatus: { readingReady: createSnapshotStore(false) } },
    workspaces: workspacesService,
    get(name) { return this[name]; },
    slots: { ...slots.scope(), provideRoot: noop },
    locale, remote: { directoryPicker: {}, $host: {} },
    remoteAccess: { source: (scope, id, action) => ({
      getSnapshot: () => scope === 'workspace' ? permitsWorkspace(id, action) : permits(id, action),
    }) },
    shortcuts: { catalog: shortcutReference.catalog, register: unsubscribe },
    contextMenus: { active: menu, register(definition) { definitions.push(definition); return noop; } },
    layout: {},
    waterfall: (_name, _id, fallback) => fallback(),
    on: unsubscribe,
    emit: noop,
    effect: (run, label) => label === 'ui-workspace: Workspace navigation policy' ? noop : run() ?? noop,
  };
  const actionButton = { width: 20, height: 22, margin: [0], flexNone: true };
  function render(tag, props, key) {
    if (tag === 'input' && props['data-modal-autofocus']) {
      return jsx(tag, { ...props, 'data-dshr-native-slot': 'session-rename', style: { ...props.style, fullWidth: true } }, key);
    }
    if (tag == null) throw new Error('Missing workspace primitive for ' + Object.keys(props).join(','));
    if (typeof tag !== 'string') return jsx(tag, props, key);
    const classes = props.className?.split(/\s+/) ?? [];
    let style = props.style;
    const group = Boolean(props.style && Object.hasOwn(props.style, '--dsh-workspace-indent') && !props['data-row-key']);
    const row = /^(workspace|session):/.exec(props['data-row-key'])?.[1];
    const marker = ['wnFoaW_dropBefore', 'GAkraW_workspaceDropBefore'].some(name => classes.includes(name)) ? 'before'
      : ['wnFoaW_dropAfter', 'GAkraW_workspaceDropAfter'].some(name => classes.includes(name)) ? 'after' : undefined;
    if (group) {
      style = { ...style, flexDirection: 'column', fullWidth: true };
    }
    if (classes.includes('GAkraW_root')) {
      style = { ...style, flexDirection: 'column', flexGrow: true, flexNone: false, minHeight: 0, fullWidth: true };
    }
    if (props['data-sidebar-list-area'] !== undefined) {
      style = { ...style, fullWidth: true, flexGrow: true, minHeight: 0, scroll: true, marginLeft: 0, marginRight: 0, paddingLeft: 0, paddingRight: 0 };
    }
    if (tag === 'input' && props.tabIndex === -1) return null;
    if (classes.includes('GAkraW_sectionLabel') && !classes.includes('GAkraW_sectionLabelHidden')) {
      style = { ...style, flexGrow: true, flexNone: false, maxWidthFraction: null };
    }
    const children = marker ? [...React.Children.toArray(props.children), jsx('div', {
      'data-dshr-insert-marker': marker,
      style: { position: 'absolute', left: 3, right: 3, height: 2, radius: 1,
        [marker === 'before' ? 'top' : 'bottom']: 0, pointerEvents: 'none',
        backgroundColor: host.token('--dsw-alias-state-business-primary') },
    }, 'insertion-marker')] : props.children;
    props = { ...props, children, style: marker ? { ...style, position: 'relative' } : style,
      'data-dshr-row-drag': group ? 'group' : row, 'data-dshr-row-marker': marker };
    if (row) props.style = { ...props.style, fullWidth: true, flexNone: true };
    return jsx(tag, props, key);
  }
  const libraries = host.load({
    workspace: 'c249ec61f269e4434ff8c8c07ac42847eee9713354525cba2b11409e927ccbc9',
  }, {
    globals: { Error },
    services: {
      'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
      '@deepseek-ai/dsh-client-store': { createSnapshotStore, defineStore: definition => ({
        create: () => bindStore(definition, next => {
          const view = host.current;
          if (!view || !next.sessionOrderByAccount) return;
          if (view.noticeAction && next.archivedFilter === 'show' && view.state.getSnapshot().archivedFilter === 'default') {
            view.lastArchivedFilter = next.archivedFilter;
            notify('showArchivedFromNotice', { id: view.noticeAction.sessionId, seq: view.noticeAction.seq });
          } else if (!view.noticeAction && next.archivedFilter && next.archivedFilter !== view.lastArchivedFilter) {
            view.lastArchivedFilter = next.archivedFilter;
            notify('filter', { filter: next.archivedFilter });
          }
          const preferences = persistedView(next);
          const encoded = JSON.stringify(preferences);
          if (encoded === view.lastPreferences) return;
          view.lastPreferences = encoded;
          view.pendingView = ++view.request;
          notify('saveView', { request: view.pendingView, view: preferences });
        }),
      }) },
      '@deepseek-ai/cordis': { Service: class Service { constructor(owner, name) {
        this.ctx = owner;
        owner[name] = this;
      } } },
    },
    components: {
      relativeTime,
      useHoverMarquee: () => ({}),
      MarqueeText: props => jsx('span', { ...props, style: { ...props.style, minWidth: 0, noWrap: true, clip: true } }),
      useRowDragPreview: () => ({ start: noop, clear: () => true }),
      AnimatedRows: ({ children, className, role, label }) => jsx('div', { className, role, 'aria-label': label,
        style: { flexDirection: 'column', gap: 2, fullWidth: true }, children }),
      HoverCard: props => jsx(host.primitives.HoverCard, { ...props, positionRight: true, width: 320 }),
      Menu: props => jsx(host.primitives.Menu, { ...props,
        positionAnchor: props.anchorRef ? composerWorkspaceAnchor : 'workspace-view-options' }),
      writeClipboard: async id => { notify('copy', { id }); return true; },
    },
  });
  libraries.get('workspace').apply(ctx, { recentViewLimit: createSnapshotStore(10) });
  const openInApp = registerWorkspaceOpen(host, ctx, notify);
  const brand = registerBrandFrame(host, archive);
  const composerPicker = registerWorkspacePicker(host, archive, ctx, {
    selectWorkspaces: select => selectStore(workspaces, select), selectSessions: select => selectStore(sessions, select),
    brandFrame: brand.component,
  });
  const schedules = registerScheduleCatalog(host, locale, { sessions, workspaces, notify });
  const renderNavigation = registerSidebarNavigation(host, locale, notify, schedules.panel, shortcutReference.catalog, brand);
  // DSH-ADAPT[workspace-gap] 工作区挂在侧栏根节点之外，显式恢复图文间距、行内边距和绘制缩进。
  // 升级时核对原版侧栏根类 wtg9ga_root 与下列三个变量。
  const sidebarVariables = {
    ...Object.fromEntries(['inline-padding', 'label-gap', 'row-padding', 'paint-inset'].map(suffix => {
      const key = '--dsh-sidebar-' + suffix;
      return [key, host.cssValue('wtg9ga_root', key)];
    })),
    '--dsh-scrollbar-width': '6px',
  };
  const renderSidebarSettings = registerSidebarSettings(host, locale, shortcutReference);
  const renderCordisPanel = registerCordisPanel(host);
  const renderSidebarCorner = registerSidebarCorner(host, archive, locale);
  const { renderSlot: renderIcon } = createSlotRenderer(jsx, slots);
  const headerMenu = registerSessionHeaderMenu(host, locale, composerPicker.headerMoreLabel,
    (key, icon) => renderIcon('contextMenu.icon', { icon }, { entryKey: key }));
  const layoutHost = registerLayout(host, locale, shortcutReference.catalog);
  const sidebarRight = registerSidebarRight(host, archive, locale, notify, {
    layoutHost, sessions, shortcutCatalog: shortcutReference.catalog,
  });
  const sessionPanel = registerSessionPanel(host, locale, { sessions, workspaces, useMediaQuery: layoutHost.useMediaQuery });
  const subagents = registerSubagentCatalog(host, locale, notify, sessionPanel);
  const jobs = registerJobList(host, locale, sessionPanel);
  const entry = slots.get(sidebarSeat);
  const services = entry.descriptor.inject();
  const viewStore = entry.descriptor.store.create();
  const t = locale.bind(entry.descriptor.locale);
  const renameForm = slots.get(overlay, 'workspace.session-rename');
  const archiveForm = slots.get(overlay, 'workspace.session-archive');
  const editProjectForm = slots.get(overlay, 'workspace.edit-project');
  const editProjectInjected = editProjectForm?.descriptor.inject();
  const rowToast = slots.get(overlay, 'workspace.row-toast');
  const rowToastService = rowToast.descriptor.inject();
  const quota = registerQuotaNotice(host, locale);
  const { hooks: { renameRequest }, settleSessionRename } = renameForm.descriptor.inject();

  function WorkspaceDialog({ view, dialog }) {
    const { kind, sessionId, ticket } = dialog;
    const dismiss = () => notify('dismissDialog', { id: sessionId, ticket });
    const submit = (operation, id, fields) => new Promise((resolve, reject) => {
      if (host.current !== view || id !== sessionId) return reject(t('cancel'));
      const request = ++view.request;
      view.dialogRequests.set(request, { resolve, reject });
      notify(operation, { id, ticket, request, ...fields });
    });
    return jsx('div', { 'data-dshr-seat': 'workspace-dialog', children: kind === 'rename'
      ? jsx(renameForm.component, { t, useRenameRequest: select => select(dialog), settleSessionRename: dismiss,
        renameSession: (id, title) => submit('submitRename', id, { title }) })
      : jsx(archiveForm.component, { t, useArchiveRequest: select => select(dialog), settleSessionArchive: dismiss,
        stopAndArchiveSession: id => submit('confirmArchive', id) }) });
  }

  function WorkspaceNotice({ view, notice, native = true }) {
    const dismissToast = () => {
      if (!native) rowToastService.dismissToast();
      else if (!view.noticeAction) notify('dismissArchiveNotice', { id: notice.sessionId, seq: notice.seq });
    };
    const renderFactorySlot = (name, props) => {
      if (name !== toastFactory) return null;
      if (!native) return jsx(slots.factory(name).component, props);
      return jsx(slots.factory(name).component, { ...props, actions: props.actions?.map(action => ({ ...action, onClick: () => {
        if (host.current !== view || view.state.getSnapshot().archiveNotice?.seq !== notice.seq) return;
        view.noticeAction = notice;
        try { action.onClick(); } finally { delete view.noticeAction; }
      } })) });
    };
    const renderSlot = (name, props, options) => {
      if (name !== toastSlot) return null;
      const entry = slots.get(name, options.entryKey);
      return entry && jsx(entry.component, { ...props, ...entry.descriptor.inject(), t,
        useStore: viewStore.useStore, renderFactorySlot });
    };
    return jsx('div', { 'data-dshr-seat': 'workspace-notice', children:
      jsx(rowToast.component, { useToast: select => select(notice), dismissToast, renderSlot }) });
  }
  const useSessionAccess = permits;
  const useWorkspaceAccess = (id, action) => host.current?.state.getSnapshot().canNavigate && (
    action === 'session/create' || action === 'workspace/insertBefore' && workspaces.getSnapshot().items.some(item => item.workspaceId === id));
  const stateValue = select => select({ activePanelId: null });
  const sameMenuTarget = (left, right) => {
    if (!left || !right || left.kind !== right.kind) return false;
    return left.kind === 'session'
      ? left.value?.sessionId === right.value?.sessionId
      : left.value?.workspaceId === right.value?.workspaceId;
  };

  function WorkspaceMenu({ target }) {
    const supported = target?.kind === 'session' || target?.kind === 'workspace';
    const resolved = React.useMemo(() => {
      if (!supported) return null;
      const abort = new AbortController();
      const matching = definitions.filter(item => item.target === target.kind).sort((a, b) => a.order - b.order);
      const syncGroups = [];
      const asyncJobs = [];
      for (let index = 0; index < matching.length; index++) {
        let output;
        try {
          output = matching[index].resolve(target.value, abort.signal);
        } catch {
          output = [];
        }
        if (output && typeof output.then === 'function') {
          syncGroups.push([]);
          asyncJobs.push([index, output]);
        } else {
          syncGroups.push(output ?? []);
        }
      }
      return { abort, syncGroups, asyncJobs };
    }, [supported, target]);
    const [asyncState, setAsyncState] = React.useState(null);
    React.useEffect(() => {
      if (!resolved) return undefined;
      const { abort, syncGroups, asyncJobs } = resolved;
      if (!asyncJobs.length) return () => abort.abort();
      let active = true;
      const groups = syncGroups.map(group => [...group]);
      for (const [index, promise] of asyncJobs) {
        Promise.resolve(promise).then(items => {
          if (!active || abort.signal.aborted) return;
          groups[index] = items ?? [];
          setAsyncState({ forResolved: resolved, groups: groups.map(group => [...group]) });
        }, () => {});
      }
      return () => {
        active = false;
        abort.abort();
      };
    }, [resolved]);
    if (!resolved) return null;
    const renderItem = item => ({ ...item,
      icon: item.icon && renderIcon('contextMenu.icon', { icon: openInApp.icon(item.icon) }, { entryKey: item.icon.key }),
      children: item.children?.map(renderItem),
    });
    const groups = asyncState?.forResolved === resolved ? asyncState.groups : resolved.syncGroups;
    const items = groups.flat().flatMap(item => [
      ...item.separatorBefore ? [{ type: 'separator', id: item.id + '-separator' }] : [],
      renderItem(item),
    ]);
    return jsx(host.primitives.Menu, {
      open: true, positionAnchor: contextAnchor, items, onClose: () => menu.set(null),
      onSelect: id => {
        (items.find(item => item.id === id) ?? items.flatMap(item => item.children ?? []).find(item => item.id === id))?.run?.();
        menu.set(null);
      },
    });
  }

  function Browser({ view }) {
    const snapshot = selectStore(view.state, item => item);
    const dragRevision = selectStore(view.dragRevision, item => item);
    const menuState = selectStore(menu, item => item);
    const rowToastNotice = selectStore(rowToastService.hooks.toast, item => item);
    const target = menuState?.target ?? null;
    const opener = menuState?.opener ?? null;
    const statuses = React.useMemo(() => new Map(snapshot.statuses), [snapshot.statuses]);
    const renderFactorySlot = (name, { target: row, label, className, opener: rowOpener }) => {
      if (name !== 'contextMenu.button' || (row?.kind !== 'session' && row?.kind !== 'workspace')) return null;
      const open = sameMenuTarget(target, row);
      return jsx('button', { 'aria-label': label, className,
        style: { ...actionButton, anchorName: open ? contextAnchor : undefined },
        onClick: event => { event.stopPropagation(); menu.set(open ? null : { target: row, opener: rowOpener }); },
        children: jsx(host.primitives.IconEllipsisOutlineRegular, { size: 14 }) });
    };
    const renderSlot = (name, owner) => {
      if (name === 'sidebar.session.row.leading' && snapshot.schedule) return schedules.mark(owner.sessionId);
      if (name === 'sidebar.session.row.hover' && snapshot.schedule) return schedules.hover(owner.sessionId);
      if (name !== rowActions) return null;
      return slots.entriesOfSlot(name).map(({ descriptor, component }) => {
        const props = descriptor.inject();
        const archive = descriptor.id === 'archive';
        return jsx(component, {
          ...props, ...owner, t, useSessionAccess,
          ...bindClientHooks(props.hooks),
          ...(archive ? { archiveSession: id => notify('archive', { id }),
            unarchiveSession: id => notify('unarchive', { id }) } : {}),
        }, descriptor.id);
      });
    };
    const stableOpen = React.useCallback(id => notify('openSession', { id }), []);
    const stableStart = React.useCallback(id => notify('newSession', { id }), []);
    const stableAddWs = React.useCallback(() => notify('chooseWorkspace'), []);
    const stableUnarchive = React.useCallback(async id => notify('unarchive', { id }), []);
    const stableRename = React.useCallback(id => notify('rename', { id }), []);
    const stableArchivedNotice = React.useCallback(() => notify('archivedNotice'), []);
    const stableUseContextMenu = React.useCallback(() => ({ getTriggerProps: (row, props, rowOpener) => ({
      ...props,
      onContextMenu: (row?.kind === 'session' || row?.kind === 'workspace') ? event => {
        event.preventDefault();
        event.stopPropagation();
        menu.set({ target: row, opener: rowOpener });
      } : undefined,
    }) }), []);
    const hostInfo = React.useMemo(() => ({ home: snapshot.home }), [snapshot.home]);
    const collapsed = snapshot.sidebarNavigation?.collapsed === true;
    const hasSidebar = Boolean(snapshot.sidebarNavigation);
    const sidebar = jsx('div', {
      // Keep the original search state mounted when GPUI removes the tree from layout.
      'data-dshr-seat': collapsed ? 'sidebar.workspaces.collapsed' : sidebarSeat,
      style: { fullWidth: true, flexDirection: 'column', flexGrow: true, minHeight: 0 },
      onKeyDown(event) {
        if (event.key === 'Escape' && !event.nativeEvent.isComposing && menu.getSnapshot()) {
          event.preventDefault();
          menu.set(null);
        }
      },
      children: [jsx(entry.component, {
        ...services, t, wide: !collapsed, usePanelInfo: stateValue, expandSidebar: noop,
        useSectionScroller: () => ({ bindScrollerRef: noop }),
        ...bindClientHooks({ sessions, workspaces }),
        useSessionStatus: select => select(statuses),
        useStore: viewStore.useStore, actions: view.actions,
        useSessionAccess, useWorkspaceAccess, useHostInfo: select => select(hostInfo),
        useHeaderActionCount: select => select(0),
        useSearchRetryMs: select => select(undefined),
        useSearchRetryMaxMs: select => select(undefined),
        useWorkspaceActionRequest: select => selectStore(services.hooks.workspaceActionRequest, select),
        useWorkspaceShortcuts: select => selectStore(services.hooks.workspaceShortcuts, select),
        useShortcuts: select => selectStore(shortcutReference.catalog, select), useDirectoryFlow: select => select(snapshot.canNavigate),
        requestAddWorkspace: stableAddWs,
        startSession: stableStart,
        open: stableOpen,
        unarchiveSession: stableUnarchive,
        requestSessionRename: stableRename,
        notifyArchivedNotOpenable: stableArchivedNotice,
        searchSessions: search, renderSlot, renderFactorySlot,
        useContextMenuTarget: select => select(target),
        useContextMenuOpener: select => select(opener),
        useContextMenu: stableUseContextMenu,
      }, 'workspace:' + dragRevision), jsx(WorkspaceMenu, { target }, 'menu')] }, sidebarSeat);
    const dialog = snapshot.dialog;
    const notice = snapshot.archiveNotice;
    const activeNotice = notice ?? rowToastNotice;
    const noticeKey = notice ? `archive:${notice.seq}` : rowToastNotice ? `row-toast:${rowToastNotice.kind}:${rowToastNotice.count ?? ''}` : undefined;
    const settingsParts = renderSidebarSettings(view, snapshot);
    const cordisPanel = !collapsed && renderCordisPanel(view, snapshot, locale);
    const navigation = renderNavigation(snapshot, hasSidebar ? {
      workspaces: sidebar,
      cordis: cordisPanel,
      settings: settingsParts.launcher,
    } : {});
    const hasHeader = Boolean(snapshot.sessionHeader) && snapshot.sessionHeader.session === snapshot.selected;
    const viewportWidth = host.current?.viewportWidth ?? 1280;
    const leftChrome = hasSidebar && !collapsed ? (snapshot.sidebarNavigation?.width ?? 280) : 0;
    const rightChrome = snapshot.rightSidebar?.open
      ? (snapshot.rightSidebar.fullscreen
        ? viewportWidth
        : Math.min(Math.max(300, Math.round(viewportWidth * 0.45)), Math.round(viewportWidth * 0.7)))
      : 0;
    sessionPanel.updateChromeInsets(leftChrome, rightChrome);
    const headerSlots = hasHeader ? {
      actions: () => [
        !snapshot.sessionHeader.hideChrome && jsx('div', {
          'data-dshr-native-slot': 'session-header-agent-label',
          style: { flexDirection: 'row', alignItems: 'center', flexNone: true },
        }, 'agent-label'),
        subagents.render(view, snapshot.subagentCatalog),
        jobs.render(view, snapshot.jobSession),
      ],
      utilities: () => [
        !snapshot.sessionHeader.hideChrome && sessionPanel.renderToggle(snapshot.selected, snapshot.home),
        schedules.render(view, snapshot.schedule),
      ],
      corner: () => renderSidebarCorner(view, snapshot.sidebarCorner),
      moreMenu: () => view.headerMenu.render(snapshot.sessionHeaderMenu),
    } : undefined;
    const guard = (name, resetKey, children, seat) => (
      host.ErrorBoundary && children
        ? jsx(host.ErrorBoundary, { name, resetKey, seat, children }, `boundary:${name}`)
        : children
    );
    return jsx('div', { children: [navigation,
      !hasSidebar && guard('sidebar.workspaces', snapshot.selected, sidebar, sidebarSeat),
      openInApp.render(snapshot), composerPicker.render(view, snapshot),
      composerPicker.renderSessionTitle(view, snapshot, headerSlots),
      !hasSidebar && guard('sidebar.cordis', snapshot.selected, cordisPanel),
      !hasSidebar && settingsParts.launcher,
      guard('workspace.settings', snapshot.settingsGeneration, settingsParts.modal, 'workspace.settings'),
      !hasHeader && renderSidebarCorner(view, snapshot.sidebarCorner),
      !hasHeader && view.headerMenu.render(snapshot.sessionHeaderMenu),
      !hasHeader && subagents.render(view, snapshot.subagentCatalog),
      !hasHeader && jobs.render(view, snapshot.jobSession),
      hasHeader && !snapshot.sessionHeader.hideChrome && sessionPanel.renderAside(snapshot.selected, snapshot.home),
      guard('sidebar.right', `${snapshot.selected ?? ''}\0${snapshot.rightSidebar?.activeKind ?? ''}`, sidebarRight.renderRightbar(view, snapshot)),
      snapshot.schedule?.main && guard('workspace.main', snapshot.schedule?.revision, schedules.main(snapshot.schedule), 'workspace.main'),
      !hasHeader && schedules.render(view, snapshot.schedule), snapshot.schedule && schedules.toast(),
      activeNotice && jsx(WorkspaceNotice, { view, notice: activeNotice, native: Boolean(notice) }, noticeKey), jsx(quota.QuotaNotice, {}, 'quota-notice'),
      !snapshot.hideShortcuts && guard('shortcut.reference', snapshot.selected, shortcutReference.render()),
      editProjectForm && editProjectInjected && jsx(editProjectForm.component, {
        ...editProjectInjected,
        ...bindClientHooks(editProjectInjected.hooks),
        useWorkspaces: select => selectStore(workspaces, select),
        useRemoteAccess: () => false,
        renderSlot: () => null,
        t,
      }, 'edit-project'),
      dialog && guard('workspace.dialog', dialog.ticket, jsx(WorkspaceDialog, { view, dialog }, `dialog:${dialog.ticket}`))] });
  }

  function sameStringArray(a, b) {
    if (a === b) return true;
    if (!a || !b || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }

  function reuseSessions(prev, next) {
    if (!prev || !next || prev.phase !== next.phase) return next;
    const pMap = prev.byId ?? {};
    const nMap = next.byId ?? {};
    const pKeys = Object.keys(pMap);
    const nKeys = Object.keys(nMap);
    let byIdSame = pKeys.length === nKeys.length;
    const mergedById = {};
    for (const id of nKeys) {
      const p = pMap[id];
      const n = nMap[id];
      if (p && p.id === n.id && p.cwd === n.cwd && p.title === n.title &&
          p.updatedAt === n.updatedAt && p.blank === n.blank && p.archived === n.archived &&
          (p.retainedBy?.mainView ?? 0) === (n.retainedBy?.mainView ?? 0)) {
        mergedById[id] = p;
      } else {
        mergedById[id] = n;
        byIdSame = false;
      }
    }
    const idsSame = sameStringArray(prev.ids, next.ids);
    if (byIdSame && idsSame && Object.keys(next.projectionsBySession ?? {}).length === 0 &&
        Object.keys(prev.projectionsBySession ?? {}).length === 0) {
      return prev;
    }
    return {
      ...next,
      ids: idsSame ? prev.ids : next.ids,
      byId: byIdSame ? pMap : mergedById,
    };
  }

  function reuseWorkspaces(prev, next) {
    if (!prev || !next || prev.phase !== next.phase || prev.state !== next.state) return next;
    const pItems = prev.items ?? [];
    const nItems = next.items ?? [];
    let itemsSame = pItems.length === nItems.length;
    const mergedItems = nItems.map((n, i) => {
      const p = pItems[i];
      if (p && p.workspaceId === n.workspaceId && p.path === n.path &&
          p.title === n.title && sameStringArray(p.sessionIds, n.sessionIds)) {
        return p;
      }
      itemsSame = false;
      return n;
    });
    const pinSame = sameStringArray(prev.pinnedSessionIds, next.pinnedSessionIds);
    const archSame = sameStringArray(prev.archivedSessionIds, next.archivedSessionIds);
    if (itemsSame && pinSame && archSame) return prev;
    return {
      ...next,
      items: itemsSame ? pItems : mergedItems,
      pinnedSessionIds: pinSame ? prev.pinnedSessionIds : next.pinnedSessionIds,
      archivedSessionIds: archSame ? prev.archivedSessionIds : next.archivedSessionIds,
    };
  }

  function reuseStatuses(prev, next) {
    if (!prev || !next || prev.length !== next.length) return next;
    for (let i = 0; i < next.length; i++) {
      const [pid, ps] = prev[i];
      const [nid, ns] = next[i];
      if (pid !== nid || Boolean(ps?.running) !== Boolean(ns?.running) ||
          Boolean(ps?.completionUnread) !== Boolean(ns?.completionUnread) ||
          (ps?.pendingInteraction?.kind ?? null) !== (ns?.pendingInteraction?.kind ?? null)) {
        return next;
      }
    }
    return prev;
  }

  function update(view, incoming) {
    const snapshot = workspaceClients(incoming);
    const previous = view.state.getSnapshot();
    const nextSessions = reuseSessions(sessions.getSnapshot(), snapshot.sessions);
    const nextWorkspaces = reuseWorkspaces(workspaces.getSnapshot(), snapshot.workspaces);
    const nextStatuses = reuseStatuses(previous?.statuses, snapshot.statuses);
    const stableSnapshot = {
      ...snapshot,
      sessions: nextSessions,
      workspaces: nextWorkspaces,
      statuses: nextStatuses,
    };
    batchUpdates(() => {
      if (stableSnapshot.sidebarNavigation?.collapsed && !previous.sidebarNavigation?.collapsed) {
        menu.set(null);
        services.closeAddWorkspace();
        delete view.rowTransfer;
      }
      host.selectRequestSession(view, stableSnapshot.selected ?? null);
      if (stableSnapshot.workspaceView && view.pendingView === undefined) restoreView(view, stableSnapshot.workspaceView);
      if (viewStore.getSnapshot().archivedFilter !== stableSnapshot.archivedFilter) {
        view.lastArchivedFilter = stableSnapshot.archivedFilter;
        viewStore.actions.setArchivedFilter(stableSnapshot.archivedFilter);
      }
      for (const [id, expanded] of Object.entries(stableSnapshot.expanded)) {
        if (viewStore.getSnapshot().groupExpansion[id] !== expanded) viewStore.actions.setGroupExpanded(id, expanded);
      }
      sessions.set(nextSessions);
      workspaces.set(nextWorkspaces);
      openInApp.update(stableSnapshot.appOpen);
      view.headerMenu.update(stableSnapshot.sessionHeaderMenu);
      view.state.set(stableSnapshot);
    });
    // The header only needs active reminders. Refresh the shared catalog
    // when a manager first subscribes to paused and ended tasks too.
    if (previous.schedule?.revision !== stableSnapshot.schedule?.revision
      || (!previous.schedule?.main && stableSnapshot.schedule?.main)) schedules.changed();
  }

  function restoreView(view, preferences) {
    const encoded = JSON.stringify(persistedView(preferences));
    if (view.lastPreferences === encoded) return;
    view.lastPreferences = encoded;
    viewStore.set({ ...viewStore.getSnapshot(), ...preferences });
  }
  return { receive(message) {
    if (message.kind === 'show') {
      const view = host.open(message, { cssVariables: sidebarVariables, state: createSnapshotStore(message.snapshot), request: 0, dialogRequests: new Map(),
        dragRevision: createSnapshotStore(0), lastPreferences: JSON.stringify(persistedView(viewStore.getSnapshot())),
        lastArchivedFilter: viewStore.getSnapshot().archivedFilter,
        actions: { ...viewStore.actions,
          setGroupExpanded(id, expanded) {
            viewStore.actions.setGroupExpanded(id, expanded);
            notify('expandGroup', { id, expanded });
          },
          setArchivedFilter(filter) {
            view.lastArchivedFilter = filter;
            viewStore.actions.setArchivedFilter(filter);
            notify('filter', { filter });
          },
        } });
      view.headerMenu = headerMenu.open(view);
      shortcutReference.open(view, message.shortcutHome);
      view.disposers.push(() => {
        shortcutReference.dispose();
        menu.set(null);
        services.settleWorkspaceAction();
        rowToastService.dismissToast();
        schedules.dispose(view);
        for (const done of view.dialogRequests.values()) done.reject(t('cancel'));
        view.dialogRequests.clear();
      });
      view.disposers.push(renameRequest.subscribe(() => {
        const request = renameRequest.getSnapshot();
        if (request) {
          notify('rename', { id: request.sessionId });
          settleSessionRename();
        }
      }));
      update(view, message.snapshot);
      host.mount(view, jsx(Browser, { view }));
      return;
    }
    const view = host.current;
    if (view?.serial !== message.serial) return;
    if (message.kind === 'update') update(view, message.snapshot);
    else if (message.kind === 'chatAppend') quota.append(message.event);
    else if (message.kind === 'canvasLayout') brand.layout(view, message);
    else if (message.kind === 'workspaceViewResult' && message.request === view.pendingView) {
      view.pendingView = undefined;
      restoreView(view, message.view);
    } else if (message.kind === 'cancelSidebarDrag') {
      delete view.rowTransfer;
      view.dragRevision.set(view.dragRevision.getSnapshot() + 1);
    }
    else if (message.kind === 'openSearch') services.requestSearch();
    else if (message.kind === 'shortcutReference' && !view.state.getSnapshot().hideShortcuts) shortcutReference.toggle(message.modal ?? null);
    else if (message.kind === 'dialogResult') {
      const done = view.dialogRequests.get(message.request);
      view.dialogRequests.delete(message.request);
      if (message.error) done?.reject(message.error);
      else done?.resolve();
    }
    else if (message.kind === 'outside') {
      menu.set(null);
      host.dispatch(view, message);
    } else host.dispatch(view, message);
  } };
}
