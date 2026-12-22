// Shared business inputs for the unmodified browser and GPUI Clients.
export function hostScenes(React, clients, createSlots, emit) {
  const t = (key, values = {}) => values.name ? key + ':' + values.name : key;

  function Goal({ view }) {
    const [goal, setGoal] = React.useState({ id: 'fixture-goal', revision: 1, phase: 'active', objective: 'Original objective' });
    const apply = (action, changed) => async () => {
      setGoal(previous => ({ ...previous, ...changed }));
      emit(view, 'goal', { action, changed });
      return { ok: true };
    };
    return React.createElement(clients.get('goal').GoalDock, {
      useProjection: () => ({ goal }),
      useGoalActivation: select => select({ id: goal.id, revision: goal.revision, activation: 'armed' }),
      onEdit: objective => apply('edit', { objective })(),
      onPause: apply('pause', { phase: 'paused' }),
      onResume: apply('resume', { phase: 'active' }),
      onClear: apply('clear', { phase: 'complete' }),
      t,
    });
  }

  const attachmentsSeat = 'conversation.input.attachments';
  const slots = createSlots([attachmentsSeat]);
  clients.get('attachment').apply({
    fileDrag: { read() {}, actions: {} },
    slots,
  });
  const { component: Attachments } = slots.get(attachmentsSeat);

  function Files({ view }) {
    const [attachments, setAttachments] = React.useState(
      ['ready', 'error', 'uploading'].map(id => ({ id, kind: 'file', file: { name: id + '.txt', size: 1536 } })),
    );
    const [uploads, setUploads] = React.useState({
      ready: { status: 'ready' }, error: { status: 'error' }, uploading: { status: 'uploading', loaded: 3, total: 6 },
    });
    return React.createElement(Attachments, {
      attachments, uploads, canAcceptDrop: false, t,
      useDocumentPortal: () => React.Fragment,
      onRemoveAttachment(id) {
        setAttachments(previous => previous.filter(item => item.id !== id));
        emit(view, 'file', { action: 'remove', id });
      },
      onRetryFile(id) {
        setUploads(previous => ({ ...previous, [id]: { status: 'ready' } }));
        emit(view, 'file', { action: 'retry', id });
      },
    });
  }
  const noop = () => {};
  function plugin(name, seat, extra = {}, config = {}) {
    const slots = extra.slots ?? createSlots([seat]);
    const words = {};
    const translate = (key, values = {}) => (words[key] ?? key).replace(/\{(\w+)\}/g, (_, k) => values[k] ?? k);
    const store = { subscribe: () => noop, getSnapshot: () => undefined };
    clients.get(name).apply({
      slots, inject: noop, get: key => key === 'connection' ? { generation: store } : undefined,
      configForms: { describe: () => store }, on: noop, remote: { $on: noop, skills: {} },
      uiConversation: { userText: { register: noop } },
      locale: { register: (ns, locales) => Object.assign(words, locales.zh), bind: () => translate },
      effect(run, label) { if (label?.includes('dictionaries')) run(); },
      ...extra,
    }, config);
    const { component, descriptor } = slots.get(seat);
    const render = props => React.createElement(component, { t: translate, useMobile: () => false, useDocumentPortal: () => React.Fragment, renderFactorySlot: () => null, useClientSync: select => select({ syncing: false, failures: [] }), ...props });
    return Object.assign(render, { descriptor });
  }
  const suggestions = plugin('input-trigger', 'conversation.input.overlay', {
    plugin: noop, inject(_services, install) { install(this); },
  });
  function suggestionsFor(source, items) {
    const fixed = snapshot => ({ subscribe: () => noop, getSnapshot: () => snapshot });
    const menu = fixed({ open: true, highlight: { source, index: 0 },
      groups: [{ source, showGroupTitle: false, status: 'ready', items }] });
    const headers = fixed(new Map());
    return ({ view }) => suggestions({ menu, headers, onDismiss: noop, onHover: noop,
      onPick: (source, index) => emit(view, 'action', { operation: source + '/' + items[index].name }),
    });
  }
  const slash = suggestionsFor('command', [{ name: 'compact' }, { name: 'model' }]);
  const reference = suggestionsFor('reference', [{ name: 'notes', icon: 'folder', drill: true }, { name: 'alpha.txt', icon: 'file' }]);

  const model = plugin('model-selection', 'conversation.input.model', {
    plugin: noop, inject(names, run) { if (names.includes('slots')) run(this); },
  });
  function Model({ view }) {
    const [current, set] = React.useState({ provider: 'demo', model: 'first' });
    const directory = React.useMemo(() => {
      const snapshot = { status: 'ready', current, failures: [], pending: null,
        groups: [{ id: 'demo', name: 'Demo', models: [{ id: 'first', name: 'First' }, { id: 'second', name: 'Second' }] }] };
      return { subscribe: () => noop, getSnapshot: () => snapshot };
    }, [current]);
    return model({ available: true, directory, load: noop, resolveText: text => text,
      renderSlot: (_, __, options) => options?.fallback ?? null,
      async select(selection) {
        set(selection);
        emit(view, 'action', { operation: 'selectModel', selection });
        return { ok: true };
      },
    });
  }

  const permission = plugin('permission-presets', 'conversation.input.permission');
  function Permission({ view }) {
    const [currentValue, set] = React.useState('workspace-write');
    return permission({
      usePermissionCatalog: select => select({ value: { options: [
        { value: 'workspace-write', name: 'workspace' }, { value: 'read-only', name: 'read' },
      ] } }),
      useProjection: () => ({ currentValue }),
      async select(value) {
        set(value);
        emit(view, 'action', { operation: value });
        return true;
      },
    });
  }

  const skill = plugin('skill', 'tool.call.toolview');
  function Skill() {
    return skill({ phase: 'result', block: {
      callId: 'skill-1', kind: 'tool-result', call: { name: 'skill', argsRaw: '{"name":"project-guide"}' },
      content: [{ type: 'text', text: 'Skill details' }], isError: false, subCalls: [],
    }, inspect: noop });
  }

  let jobs;
  if (clients.has('jobs')) {
    const slots = createSlots(['conversation.session.header.actions']);
    try {
      jobs = plugin('jobs', 'conversation.session.header.actions', { slots });
      const orig = jobs;
      jobs = () => {
        const state = React.useMemo(() => ({ observed: {}, rows: { session: [{
          id: 'job', label: 'Background fixture', status: 'running', kind: 'shell',
          startedAt: Date.now(), output: { earliest: 0, total: 0 },
        }] } }), []);
        return orig({ sessionId: 'session', useJobs: select => select(state), watchRows: () => noop, observe: () => noop });
      };
    } catch {
      jobs = undefined;
    }
  }
  function Jobs() { return jobs ? jobs() : null; }

  // The browser uses the stock sidebar root. The worker uses the desktop's
  // actual navigation registration, including its GPUI slot boundaries.
  let sidebar;
  if (clients.has('sidebar')) {
    const root = plugin('sidebar', 'sidebar');
    sidebar = ({ view }) => root({
      collapsed: false, width: 250, drawer: false, useRemoteAccess: () => true,
      usePanels: () => [], useEntryPins: () => [], usePanelInfo: () => undefined,
      useEntryActions: () => false, useShortcuts: () => undefined,
      renderSlot: (name, _, options) => options?.children ?? null, renderFactorySlot: () => null,
      startSession: () => emit(view, 'action', { operation: 'startSidebarSession' }),
      toggleSidebar: noop, trackEntryClick: noop,
    });
  }
  const fixed = value => select => select(value);
  const empty = fixed([]);
  const store = { subscribe: () => noop, getSnapshot: () => undefined };
  const settings = plugin('settings-general', 'sidebar.settings', {
    shortcuts: { catalog: store, register: () => noop },
    remote: { $host: { isLoopback: false } },
    remoteAccess: { whenAccess: (action, run) => action === 'settings/describe' ? run() : noop },
    get: name => name === 'connection' ? { state: store, reconnect: noop } : undefined,
  });
  function Settings({ view }) {
    const [activeId, set] = React.useState('general');
    return settings({ wide: true, useStore: fixed({ open: true, activeId }),
      actions: { close: noop, select(id) { set(id); emit(view, 'action', { operation: id }); } },
      useSections: fixed([{ id: 'general', label: '常规' }, { id: 'models', label: '模型' }]),
      useShortcuts: empty, useOnboardingSteps: empty, useSessions: fixed({ byId: {} }),
      useDesktopUpdate: fixed({}), useConnectionState: fixed(undefined),
      renderSlot: (name, _, options) => name === 'settings.launcher' ? null : options?.fallback ?? null,
    });
  }
  const plugins = plugin('plugin-manager', 'main', {
    provide: noop, reflect: { provide: noop }, layout: { panelInfo: store },
    modules: { entries: { state: store, retry: async () => {} } },
    remoteAccess: { whenAccess: (action, run) => Array.from(run()) },
  });
  const manager = plugins.descriptor.inject().hooks.pluginManager.getSnapshot();
  function Plugins({ view }) {
    const [refreshing, refresh] = React.useState(false);
    return plugins({
      useConfigurations: fixed({}), usePluginManager: fixed({
        ...manager, status: 'ready', refreshStatus: refreshing ? 'refreshing' : 'idle', highlight: null, notice: null,
      }), useConfigLedger: fixed({ items: [], rows: new Map() }), usePluginTabs: empty,
      useStore: fixed({ view: { kind: 'list' }, tab: 'installed' }), actions: {},
      useBundleDetails: fixed({}), useLocale: fixed({ active: 'zh' }), ensure: noop, createHeaderRef: () => null,
      renderSlot: () => null, refresh() { refresh(true); emit(view, 'action', { operation: 'refresh' }); },
    });
  }
  let sessions;
  if (clients.has('workspace')) {
    const workspace = plugin('workspace', 'sidebar.workspaces', {
      slots: { ...createSlots(['sidebar.workspaces']), provideRoot: noop, entries: () => [], subscribe: () => noop },
      get(name) { return this[name]; }, sessions: { list: store }, workspaces: { list: store },
      remote: { directoryPicker: {}, $host: {} }, contextMenus: { register: () => noop, active: store },
      uiSession: { sessionStatus: store, adapter: { current: store } },
      shortcuts: { catalog: store, register: () => noop }, layout: {}, provide: noop,
      reflect: { provide: noop }, remoteAccess: { source: () => store },
    }, { recentViewLimit: 30 });
    sessions = ({ snapshot }) => workspace({
      wide: true, usePanelInfo: fixed({ activePanelId: null }), useSectionScroller: () => ({ bindScrollerRef: noop }),
      useWorkspaces: fixed(snapshot.workspaces), useSessions: fixed(snapshot.sessions),
      useSessionStatus: fixed(new Map()), useSessionAccess: () => true, useWorkspaceAccess: () => true,
      useStore: fixed({ groupBy: 'workspace', orderBy: 'updated', groupExpansion: snapshot.expanded,
        sessionOrderByAccount: {}, archivedFilter: 'default' }), actions: { retainAccountKeys: noop },
      useWorkspaceActionRequest: fixed(null), useShortcuts: empty, useHostInfo: fixed({}),
      useDirectoryFlow: fixed(true), useWorkspaceShortcuts: fixed({ searchRequest: 0, addRequested: false }),
      useContextMenuTarget: fixed(null), useContextMenu: () => ({ getTriggerProps: (_, props) => props }),
      useContextMenuOpener: fixed(null),
      renderSlot: () => null, renderFactorySlot: () => null,
      open: id => emit(null, 'action', { operation: 'openSession', id }),
    });
  }
  return { model: Model, sessions, settings: Settings, plugins: Plugins, goal: Goal, attachments: Files, slash, reference, permission: Permission, skill: Skill, jobs: Jobs, sidebar };
}
