import { surfaceGroup } from './react-config-contributions.mjs';
import { platform } from './react-assets.mjs';
import { installConfigForms } from './react-sidebar-settings.mjs';
import { createClientContext } from './react-client-context.mjs';
import { bindClientHooks, createSnapshotStore } from './react-state.mjs';
import { createSlotRenderer, projectRegions } from './react-slots.mjs';
import * as React from 'react';
import { createSlots } from './react-host.mjs';

export const sidebarNavigationSeat = 'sidebar.navigation';
const sidebarCaptionSeat = 'sidebar.caption';
const panels = 'sidebar.panellist';
const panelActions = panels + '.actions';
const moreAnchor = 'sidebar-panel-more';
const noop = () => {};
const subscribe = () => noop;

export function registerSidebarNavigation(host, locale, notify, schedulePanel, catalog, brand) {
  const { jsx, token } = host;
  const slots = createSlots(['sidebar', panels, panelActions, 'sidebar.brand.mark', 'sidebar.brand.name',
    'sidebar.toggle.badge', 'sidebar.workspaces', 'sidebar.footer.action', 'sidebar.settings']);
  const document = Object.create(host.document, { documentElement: { value: {
    ...host.document.documentElement,
    hasAttribute: name => name === 'data-windows-titlebar' || host.document.documentElement.hasAttribute(name),
  } } });
  const ctx = {
    locale: { ...locale, subscribe },
    slots: slots.scope(),
    shortcuts: { catalog },
    configForms: { describe: () => createSnapshotStore({}) },
    get(name) { return this[name]; },
    effect: run => run(),
    layout: {
      selectPanel: id => notify('selectSidebarPanel', { id }),
      toggleSidebar: () => notify('toggleLeftSidebar'),
    },
    uiWorkspace: { startSession: (_workspace, options) => {
      if (options === undefined) notify('startSidebarSession');
      else notify('startSidebarDraft', { session: host.current?.state.getSnapshot().selected,
        preset: options.agentPreset, prompt: options.prompt,
        append: options.whenDraftExists === 'append' });
    } },
    pluginNavigation: { openList: () => notify('selectSidebarPanel', { id: 'plugins' }) },
    inject(names, apply) {
      if (names.every(name => this[name] !== undefined)) return apply(this);
    },
    remoteAccess: { whenAccess: (action, register) => {
      if (action === 'pluginManager/listBundles') return Array.from(register());
    } },
    remote: { $on: subscribe }, on: subscribe, provide: noop,
  };

  const canNavigate = React.createContext({ start: false, plugins: false, schedules: false, selected: null });
  const sidebarSlots = React.createContext({ workspaces: null, cordis: null, settings: null });
  const selectStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
  const captionButton = () => ({
    flexDirection: 'row', alignItems: 'center', justifyContent: 'center', flexNone: true,
    position: null, top: null, right: null, bottom: null, left: null,
    width: 28, height: 28, fullWidth: false, padding: [0], margin: [0],
    radius: 6, backgroundColor: null, borderColor: null,
    hoverColor: token('--dsw-alias-interactive-bg-hover'),
    color: token('--dsw-alias-label-secondary'),
  });
  function Row({ original, start }) {
    const access = React.useContext(canNavigate);
    const selected = original['aria-current'] === 'page';
    const panel = original['data-dshr-panel'];
    if (access.hidden?.includes(panel)) return null;
    const more = original['aria-haspopup'] === 'menu';
    const { hoverColor } = host.styleFor(original.className);
    const children = original.children;
    return jsx('button', { ...original, ...(access.collapsed && start ? { className: undefined } : {}), 'aria-selected': selected, disabled: !(start || more ? access.start : access[panel]),
      'data-dshr-selector-attributes': more ? { 'aria-haspopup': 'menu' } : undefined,
      onKeyDown(event) {
        if (more && !original['aria-expanded'] && access.start
          && event.key === 'ArrowDown' && !event.nativeEvent.isComposing) {
          event.preventDefault();
          original.onClick(event);
        }
      },
      style: access.collapsed && start ? captionButton() : { ...original.style, fullWidth: true, flexGrow: false,
        ...(selected || more && original['aria-expanded'] ? { backgroundColor: hoverColor } : {}) },
      children,
    });
  }

  function PanelMoreMenu({ className, listClassName, open, onClose, ...props }) {
    const { start, selected } = React.useContext(canNavigate);
    const owner = React.useRef(selected);
    const visible = open && start && owner.current === selected;
    React.useEffect(() => {
      if (open && !visible) onClose();
      if (!open) owner.current = selected;
    }, [open, visible, selected, onClose]);
    return jsx(host.primitives.Menu, { ...props, className, contextual: true, open: visible, onClose,
      positionAnchor: moreAnchor, anchorStyle: { flexDirection: 'column', fullWidth: true }, menuStyle: { width: 288 } });
  }

  function SessionAction({ children }) { return children; }

  function Navigation({ children }) {
    const { collapsed } = React.useContext(canNavigate);
    const scrollRegion = projectRegions(children, props =>
      props.className?.split(/\s+/).includes('wtg9ga_scrollRegion'))[0];
    if (!collapsed) {
      const regions = projectRegions(children, () => true);
      return jsx('div', { 'data-dshr-seat': sidebarNavigationSeat,
        className: 'wtg9ga_root',
        style: { flexDirection: 'column', fullWidth: true, heightFraction: 1, minHeight: 0 },
        children: regions.map((child, index) => React.cloneElement(child, {
          key: child === scrollRegion ? 'scrollRegion' : child.props?.['data-window-drag'] ? 'logo' : (child.key ?? index),
        })),
      });
    }
    const regions = projectRegions(children, (props, type) =>
      props['data-window-drag']
      || type === SessionAction
      || type === host.primitives.Toast);
    return jsx('div', { 'data-dshr-seat': sidebarCaptionSeat,
      style: { flexDirection: 'row', alignItems: 'center',
        fullWidth: false, gap: 8, padding: [0],
        backgroundColor: null, height: null, heightFraction: null },
      children: [
        ...regions.map((child, index) => React.cloneElement(child, {
          key: child.props?.['data-window-drag'] ? 'logo' : (child.key ?? index),
          ...(child.props?.['data-window-drag']
            ? { style: { ...child.props.style, padding: [0], margin: [0], height: 28, alignItems: 'center' } }
            : {}),
        })),
        scrollRegion && React.cloneElement(scrollRegion, {
          key: 'scrollRegion',
          'data-dshr-keep-mounted': true,
          style: { ...scrollRegion.props.style, hidden: true },
        }),
      ],
    });
  }

  function render(tag, props, key) {
    const classes = props.className?.split(/\s+/) ?? [];
    if (Object.hasOwn(props, 'data-shortcut-modal')) return jsx(Navigation, { children: props.children }, key);
    if (props['data-sidebar-toggle']) {
      return jsx('button', { ...props, 'data-dshr-native-slot': 'left-sidebar-toggle',
        style: { ...props.style, ...captionButton() } }, key);
    }
    if (classes.includes('wtg9ga_newSession')) return jsx(Row, { original: props, start: true }, key);
    if (classes.includes('wtg9ga_scrollArea')) {
      return jsx(tag, { ...props, style: { ...props.style, flexDirection: 'column', flexGrow: true, minHeight: 0, scroll: false, clip: true, margin: [0], padding: [8, 0, 0, 0], gap: 2 } }, key);
    }
    if (classes.includes('wtg9ga_panelRow')) {
      const icon = React.Children.toArray(props.children)[0]?.props.children;
      const id = icon?.props?.id;
      return jsx(Row, { original: { ...props, 'data-dshr-panel': id } }, key);
    }
    return jsx(tag, props, key);
  }

  const clients = host.load({
    sidebar: '063bbf10cf01fd8bf3fde6ba5adbd6cebd2b3d8163e3e8fc82ae74351b98ab1a',
    'plugin-manager': '01fd3ab4efacefa2b5ee26cb81bcf930d5dfeb818414395327611114177fe3bf',
    'entry-customization': '1d57371b633e66b61e82b0222781368603203b8c7b139bbd5e7b42860d989906',
  }, {
    globals: { document },
    services: {
      'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    },
    components: { useModalLayer: noop, isDarwinDesktop: () => platform === 'darwin',
      Menu: PanelMoreMenu, focusWithoutRing: element => element?.focus(),
    },
  });
  clients.get('plugin-manager').apply(ctx);
  slots.register(schedulePanel.descriptor, schedulePanel.component);
  clients.get('sidebar').apply(ctx);
  clients.get('entry-customization').apply(ctx);

  const sidebar = slots.get('sidebar');
  const { hooks, ...actions } = sidebar.descriptor.inject();
  const { renderFactorySlot } = createSlotRenderer(jsx, slots);
  function PanelActions({ entry, owner }) {
    const props = entry.descriptor.inject();
    const { plugins } = React.useContext(canNavigate);
    return jsx(entry.component, { ...props, ...owner, renderFactorySlot, t: locale.bind(entry.descriptor.locale),
      usePluginNavigation: select => selectStore(props.hooks.pluginNavigation, present => select(present && plugins)) });
  }
  function SlotContent({ name }) {
    const content = React.useContext(sidebarSlots);
    if (name === 'sidebar.workspaces') return content.workspaces ?? null;
    if (name === 'sidebar.footer.action') return content.cordis ?? null;
    if (name === 'sidebar.settings') return content.settings ?? null;
    return null;
  }
  const renderSlot = (name, owner, options) => {
    if (name === 'sidebar.session.action') return jsx(SessionAction, { children: options.children });
    if (name === 'sidebar.brand.mark') {
      return brand?.brandMark ? jsx(brand.brandMark.component, owner ?? {}) : (options?.fallback ?? null);
    }
    if (name === 'sidebar.brand.name') {
      return brand?.brandName ? jsx(brand.brandName.component, owner ?? {}) : (options?.fallback ?? null);
    }
    if (name === 'sidebar.toggle.badge') {
      const badge = slots.get('sidebar.toggle.badge');
      return badge ? jsx(badge.component, owner ?? {}) : (options?.fallback ?? null);
    }
    if (name === 'sidebar.workspaces' || name === 'sidebar.footer.action' || name === 'sidebar.settings') {
      return jsx(SlotContent, { name });
    }
    if (name !== panelActions) return options?.fallback ?? null;
    return slots.entriesOfSlot(name).map(entry => jsx(PanelActions, { entry, owner }, entry.descriptor.id));
  };
  const t = locale.bind(sidebar.descriptor.locale);
  function Main({ generation, revision }) {
    const instance = React.useMemo(() => {
      const slots = createSlots(['main', 'plugins.item']);
      const panelInfo = createSnapshotStore({ activePanelId: 'plugins' });
      const lifetime = new AbortController();
      const current = () => !lifetime.signal.aborted && host.current?.state.getSnapshot().manager === generation;
      const request = async (service, method, input = {}, signal) => {
        const denied = { ok: false, error: { code: 'unavailable' } };
        if (!current()) return denied;
        const result = await host.requestAction(host.current, 'panelRequest', { generation, service, method, input },
          { signal: signal ? AbortSignal.any([signal, lifetime.signal]) : lifetime.signal });
        return current() && result ? result : denied;
      };
      // 0.3 requests both lists concurrently and only probes capabilities on
      // failure. The baseline probes capabilities first. Share one Core read.
      let snapshot, initial;
      const first = new Promise(resolve => { initial = resolve; });
      let forms = first;
      const read = async key => {
        const response = await snapshot;
        return response?.ok ? { ok: true, value: response.value[key] } : { ok: false };
      };
      const refreshInventory = () => {
          snapshot = request('pluginManager', 'inventory');
          forms = snapshot.then(response => response?.forms);
          if (initial) {
            initial(forms);
            initial = undefined;
          } else context.emit('settings/document-updated');
      };
      const remote = {
        pluginRegistryProbe: {
          fastest: async () => ({ ok: false }),
        },
        pluginInventory: { list() {
          if (!snapshot) refreshInventory();
          return read('capabilities');
        } },
        pluginManager: {
          readBundleDetail: (name, language) => request('pluginManager', 'readBundleDetail', { name, language }),
          registries: () => request('pluginManager', 'registries'),
          inspect: (spec, options, signal) => request('pluginManager', 'inspect', { spec, registry: options?.registry }, signal),
          listVersions: (name, _options, signal) => request('pluginManager', 'listVersions', { name }, signal),
          installBundle: (spec, options) => request('pluginManager', 'installBundle', { spec, options }),
          cancelInstall: id => request('pluginManager', 'cancelInstall', { id }),
          waitForInstall: id => request('pluginManager', 'waitForInstall', { id }),
          updateBundle: (name, version, options) => request('pluginManager', 'updateBundle', { name, version, options }),
          removeBundle: name => request('pluginManager', 'removeBundle', { name }),
          listBundles() {
            refreshInventory();
            return read('bundles');
          },
          listPlugins: () => read('plugins'),
          // The original controller refreshes its inventory after each change.
          setBundleEnabled: (name, enabled) => request('pluginManager', 'setBundleEnabled', { name, enabled }),
          setPluginEnabled: (id, enabled) => request('pluginManager', 'setPluginEnabled', { id, enabled }),
        },
      };
      const language = createSnapshotStore({ active: 'zh', revision: 0 });
      const context = createClientContext({
        slots, locale: { ...locale, ...language }, remote,
        modules: { entries: { state: createSnapshotStore({ syncing: false, failures: [] }) } },
        layout: { ...ctx.layout, panelInfo }, remoteAccess: ctx.remoteAccess,
      });
      context.reflect = { provide: context.provide };
      remote.$on = context.on;
      const mount = surfaceGroup(host, context, true, pins => host.load(pins));
      remote.settings = {
        async describe() {
          const response = await forms;
          if (!current()) return { ok: false, error: { message: '插件页面已关闭。' } };
          const services = response?.services ?? [];
          const endpoints = { ...remote };
          if (services.includes('models')) {
            const models = (operation, fields = {}) => request('pluginManager', 'models', { operation, ...fields });
            const changeKey = async (operation, ref, value) => {
              const result = await models(operation, { ref, value });
              if (result.ok) context.emit('credentials/record-updated', ref);
              return result;
            };
            endpoints.models = {
              catalog: () => models('modelCatalog'),
            };
            endpoints.credentials = {
              describe: refs => models('describe', { refs }),
              set: (ref, value) => changeKey('set', ref, value),
              unset: ref => changeKey('unset', ref),
            };
          }
          await mount(response?.enabled ?? [], { slots, locale: context.locale, configForms: context.configForms, remote: endpoints });
          return response ?? { ok: false, error: { message: '无法读取插件设置。' } };
        },
        async mutate(ns, ops, expectedRevision) {
          const previous = forms;
          const result = await request('pluginManager', 'mutate', { ns, ops, expectedRevision });
          if (result.ok && previous === forms) {
            const data = await previous;
            forms = Promise.resolve({ ...data, value: { ...data.value,
              namespaces: data.value.namespaces.map(row => row.ns === ns ? result.value : row) } });
            context.emit('settings/document-updated', ns);
          }
          return result;
        },
      };
      installConfigForms(host, context);
      context.plugin(clients.get('plugin-manager'));
      const entry = slots.get('main', 'plugins');
      const { hooks, ...actions } = entry.descriptor.inject();
      const store = entry.descriptor.store.create();
      return { ...entry, refresh: () => context.emit('plugin-manager/changed'),
        dispose() { lifetime.abort(); context.dispose(); }, props: { ...actions, ...bindClientHooks(hooks),
        // GPUI lays out the header directly. No cloned DOM measurement tree.
        createHeaderRef: () => null,
        useDocumentPortal: () => React.Fragment, useMobile: () => false, useMediaQuery: () => false,
        useTheme: select => select({ active: { colorScheme: 'light' } }),
        ...createSlotRenderer(jsx, slots, { locale, bind: ({ descriptor }) => {
          const { hooks, ...props } = descriptor.inject?.() ?? {};
          return { ...props, ...bindClientHooks(hooks) };
        } }), t: locale.bind(entry.descriptor.locale),
        useStore: store.useStore, actions: store.actions } };
    }, [generation]);
    React.useEffect(() => instance.dispose, [instance]);
    const observed = React.useRef(revision);
    React.useEffect(() => {
      if (observed.current === revision) return;
      observed.current = revision;
      instance.refresh();
    }, [instance, revision]);
    return jsx('div', { 'data-dshr-seat': 'workspace.main', style: { flexDirection: 'column', fullWidth: true, flexGrow: true, minHeight: 0 },
      children: jsx(instance.component, instance.props) });
  }
  return function renderNavigation(snapshot, slotContent = {}) {
    const navigation = snapshot.sidebarNavigation;
    const sidebarView = navigation && jsx(canNavigate.Provider, { value: { ...navigation, selected: snapshot.selected },
      children: jsx(sidebarSlots.Provider, { value: slotContent, children: jsx(sidebar.component, {
        ...actions, t, collapsed: navigation.collapsed === true, drawer: false, width: navigation.width,
        useRemoteAccess: () => !navigation.collapsed || navigation.start,
        usePanels: select => select(hooks.panels.getSnapshot()),
        ...bindClientHooks({ entryPins: hooks.entryPins, shortcuts: hooks.shortcuts }),
        useEntryActions: select => select(hooks.entryActions.getSnapshot()),
        usePanelInfo: select => select({ activePanelId: navigation.active }),
        renderSlot, renderFactorySlot,
      }) }) });
    return snapshot.manager ? jsx(React.Fragment, { children: [
      sidebarView, jsx(Main, { generation: snapshot.manager, revision: snapshot.profileRevision }, snapshot.manager),
    ] }) : sidebarView;
  };
}
