import { surfaceGroup } from './react-config-contributions.mjs';
import * as React from 'react';
import { createClientContext, Service } from './react-client-context.mjs';
import { bindClientHooks } from './react-state.mjs';
import { createSlots, createSnapshotStore } from './react-host.mjs';

export const sidebarSettingsSeat = 'sidebar.settings';
const noop = () => {};
const useDocumentPortal = () => React.Fragment;
const empty = [];

export function installConfigForms(host, context) {
  context.plugin(host.load({
    settings: 'ebf76f56c79225a3bf484345305ee042f89ed13edd73cc76f8b16766628a17e6',
  }, { services: { '@deepseek-ai/cordis': { Service } }, globals: { structuredClone } }).get('settings'));
}

export function registerSidebarSettings(host, locale, shortcutReference) {
  const { jsx } = host;
  const slots = createSlots([sidebarSettingsSeat]);
  const settings = React.createContext(null);
  const catalog = createSnapshotStore(empty);

  // Bound the native tree after the Client has searched and sorted its full
  // collection. Page boundaries never truncate the service response.
  const pageSize = 24;
  function PagedList({ rows, list }) {
    const [page, setPage] = React.useState(0);
    const total = Math.ceil(rows.length / pageSize);
    const move = (label, target) => jsx(host.primitives.Button, { 'aria-label': label,
      disabled: target < 0 || target >= total, onClick: () => setPage(target), children: label }, label);
    return jsx('div', { style: { fullWidth: true, flexDirection: 'column', flexNone: true, gap: 8 },
      children: [
        jsx('div', { style: { fullWidth: true, flexDirection: 'row', alignItems: 'center', gap: 12 },
          children: [move('上一页', page - 1), jsx('span', { children: (page + 1) + ' / ' + total }),
            move('下一页', page + 1)] }),
        jsx('ul', { ...list, children: rows.slice(page * pageSize, (page + 1) * pageSize) }),
      ] });
  }

  const extend = (base, extra) => Object.defineProperties({}, {
    ...Object.getOwnPropertyDescriptors(base),
    ...Object.getOwnPropertyDescriptors(extra),
  });
  const row = { flexDirection: 'row', alignItems: 'center', gap: 10, fullWidth: true };
  const card = { flexDirection: 'column', get backgroundColor() { return host.token('--dsw-alias-bg-layer-1'); }, radius: 10, padding: [14, 16], fullWidth: true };
  const secondary = { get color() { return host.token('--dsw-alias-label-secondary'); }, fontSize: 13 };
  const styles = {
    AnXs9G_navTitle: { fontSize: 18, fontWeight: 600, padding: [6, 10, 16, 10] },
    AnXs9G_navList: { gap: 4, fullWidth: true },
    AnXs9G_navCell: { ...row, radius: 8, padding: [9, 10] },
    AnXs9G_active: { get backgroundColor() { return host.token('--dsw-alias-bg-skeleton'); } },
    RmVo8q_section: { gap: 18, fullWidth: true },
    RmVo8q_group: { gap: 6, fullWidth: true },
    RmVo8q_groupTitle: { fontSize: 13, fontWeight: 600, padding: [12, 0, 5, 0] },
    RmVo8q_card: extend(card, { padding: [0, 16] }),
    RmVo8q_title: { fontSize: 20, fontWeight: 600 },
    jxYm2G_description: secondary, uYSObG_description: secondary,
    jrmgQW_section: { gap: 16, fullWidth: true },
    jrmgQW_sectionHeader: { flexDirection: 'column', gap: 4, fullWidth: true },
    jrmgQW_title: { fontSize: 20, fontWeight: 600 },
    jrmgQW_intro: secondary,
    jrmgQW_rows: { flexDirection: 'column', gap: 10, fullWidth: true },
    jrmgQW_list: { flexDirection: 'column', gap: 10, fullWidth: true },
    jrmgQW_rowCard: card,
    jrmgQW_rowHead: row,
    jrmgQW_rowIdentity: { flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6, flexGrow: true, minWidth: 0 },
    jrmgQW_rowActions: { flexDirection: 'row', alignItems: 'center', gap: 8, flexNone: true },
    jrmgQW_editor: { flexDirection: 'column', gap: 14, fullWidth: true },
    jrmgQW_editorHeader: { flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 8, fullWidth: true },
    jrmgQW_field: { flexDirection: 'column', gap: 6, fullWidth: true },
    jrmgQW_fieldPair: { fullWidth: true },
    jrmgQW_fieldLabel: { flexDirection: 'row', alignItems: 'center', gap: 10, noWrap: true, fullWidth: true },
    jrmgQW_helpButton: { flexNone: true },
    jrmgQW_keyInput: { position: 'relative', fullWidth: true },
    jrmgQW_keyDisplay: { flexDirection: 'row', alignItems: 'center', gap: 4, minHeight: 32, fullWidth: true },
    jrmgQW_keyDisplayValue: { flexGrow: true, minWidth: 0, noWrap: true, clip: true },
    jrmgQW_fold: { flexDirection: 'column', gap: 12, fullWidth: true },
    jrmgQW_foldHead: { flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 8, minHeight: 28, fullWidth: true },
    jrmgQW_foldToggle: { flexDirection: 'row', alignItems: 'center', gap: 4, flexNone: true, noWrap: true },
    jrmgQW_foldTitle: { noWrap: true, flexNone: true },
    jrmgQW_foldActions: { flexDirection: 'row', alignItems: 'center', gap: 4, flexNone: true },
    jrmgQW_textAction: { flexNone: true, noWrap: true },
    jrmgQW_foldBody: { flexDirection: 'column', gap: 12, fullWidth: true },
    jrmgQW_modelEmpty: { fullWidth: true },
    jrmgQW_modelList: { flexDirection: 'column', gap: 12, fullWidth: true },
    jrmgQW_modelField: { flexDirection: 'column', gap: 6, minWidth: 0, fullWidth: true },
    jrmgQW_editorFooter: { flexDirection: 'column', gap: 12, fullWidth: true },
    jrmgQW_editorNotes: { flexDirection: 'column', gap: 4, minWidth: 0, fullWidth: true },
    jrmgQW_editorActions: { flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 8, fullWidth: true },
    jrmgQW_primaryButton: { flexNone: true, noWrap: true },
    jrmgQW_secondaryButton: { flexNone: true, noWrap: true },
    jrmgQW_dangerButton: { flexNone: true, noWrap: true },
    jrmgQW_addButton: { flexNone: true, noWrap: true },
    jrmgQW_addModelButton: { flexNone: true, noWrap: true },
    jrmgQW_addBlock: { flexDirection: 'column', gap: 12, fullWidth: true },
    jrmgQW_addCard: extend(card, { gap: 14 }),
    jrmgQW_setupCard: extend(card, { gap: 14 }),
    jrmgQW_addModes: { flexDirection: 'column', alignItems: 'flex-start', gap: 8, fullWidth: true },
    jrmgQW_addPanel: { flexDirection: 'column', gap: 14, fullWidth: true },
    jrmgQW_addActions: { flexDirection: 'row', alignItems: 'center', fullWidth: true },
    jrmgQW_modelEntry: { flexDirection: 'column', gap: 8, padding: [8, 10], radius: 10, borderWidth: 1, fullWidth: true },
    jrmgQW_modelRow: { flexDirection: 'row', alignItems: 'center', gap: 6, fullWidth: true },
    jrmgQW_modelInputTypes: { flexDirection: 'column', gap: 6, fullWidth: true },
    jrmgQW_modelInputChoices: { flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 12, fullWidth: true },
    jrmgQW_form: { flexDirection: 'column', gap: 12, fullWidth: true },
    jrmgQW_footer: { flexDirection: 'column', alignItems: 'stretch', gap: 10, fullWidth: true },
    jrmgQW_actions: { flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 8, fullWidth: true },
    Wsg8iW_section: { flexDirection: 'column', gap: 16, fullWidth: true },
    Wsg8iW_sectionHeader: { flexDirection: 'column', gap: 4, fullWidth: true },
    Wsg8iW_group: { flexDirection: 'column', gap: 10, fullWidth: true },
    Wsg8iW_cards: { fullWidth: true },
    Wsg8iW_card: { flexDirection: 'column', fullWidth: true },
    Wsg8iW_cardHead: { flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, fullWidth: true },
    Wsg8iW_cardIdentity: { flexDirection: 'row', alignItems: 'center', gap: 6, flexGrow: true, minWidth: 0 },
    Wsg8iW_cardName: { noWrap: true, minWidth: 0 },
    Wsg8iW_cardId: { noWrap: true, flexNone: true },
    Wsg8iW_cardMain: { flexDirection: 'column', gap: 8, fullWidth: true },
    Wsg8iW_cardFoot: { flexDirection: 'row', alignItems: 'center', gap: 8, fullWidth: true },
    Wsg8iW_iconButton: { flexNone: true },
    Wsg8iW_creatorButton: { flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 6, fullWidth: true, noWrap: true },
  };
  function styleFor(className) {
    const trimmed = className?.trim();
    if (!trimmed) return;
    const merged = {};
    let matched = false;
    for (const token of trimmed.split(/\s+/)) {
      if (!styles[token]) continue;
      Object.defineProperties(merged, Object.getOwnPropertyDescriptors(styles[token]));
      matched = true;
    }
    if (styles[trimmed]) {
      Object.defineProperties(merged, Object.getOwnPropertyDescriptors(styles[trimmed]));
      matched = true;
    }
    return matched ? merged : undefined;
  }
  function nativeItem(tag, props, key) {
    if (['jxYm2G_row', 'uYSObG_row'].includes(props.className)) {
      const [copy, ...controls] = React.Children.toArray(props.children);
      return jsx(tag, { ...props, style: row, children: [
        React.cloneElement(copy, { style: { ...copy.props.style, flexDirection: 'column', flexGrow: true, minWidth: 0 } }),
        ...controls,
      ] }, key);
    }
    const style = styleFor(props.className);
    return jsx(tag, style ? { ...props, style: extend(style, props.style ?? {}) } : props, key);
  }
  function renderContribution(tag, props, key) {
    if (tag === 'ul') {
      const rows = React.Children.toArray(props.children);
      if (rows.length > pageSize) return jsx(PagedList, { rows, list: props },
        JSON.stringify([key, rows.length, rows[0].key, rows.at(-1).key]));
    }
    return nativeItem(tag, props, key);
  }

  // The account Client owns its snapshot, commands and conditional account section.
  // The window supplies the launcher's controls alongside the other general items.
  function AccountActions({ useAccount, start, cancel, signOut, hasRunningAccountTasks }) {
    const account = useAccount(value => value);
    const [confirm, setConfirm] = React.useState(false);
    const [busy, setBusy] = React.useState(false);
    const [error, setError] = React.useState('');
    const attempt = account.view?.attempt;
    const signedIn = account.view?.status === 'credential-stored';
    const pending = ['initializing', 'waiting-browser', 'exchanging', 'committing'].includes(attempt?.phase);
    const run = action => async () => {
      setError('');
      setBusy(true);
      try { await action(); } catch { setError('账号操作失败，请重试。'); }
      finally { setBusy(false); }
    };
    const button = (label, action) => jsx(host.primitives.Button, {
      'aria-label': label, disabled: busy, onClick: run(action), children: label,
    }, label);
    const leave = async () => {
      if (!confirm && await hasRunningAccountTasks()) { setConfirm(true); return; }
      await signOut();
      setConfirm(false);
    };
    const status = error || (account.failed ? '无法读取账号状态' : !account.view ? '正在读取账号…'
      : signedIn ? confirm ? '仍有任务正在运行，退出可能中断任务。' : 'DeepSeek 账号已登录'
      : pending ? '请在浏览器中完成登录' : account.loginFailed || ['expired', 'failed'].includes(attempt?.phase)
        ? '登录未完成，请重试。' : 'DeepSeek 账号');
    return jsx('div', { style: { fullWidth: true, flexDirection: 'row', alignItems: 'center', gap: 10, padding: [12, 0] },
      children: [jsx('span', { style: { flexGrow: true, minWidth: 0, fontSize: 14, lineHeight: 22 }, children: status }),
        signedIn && confirm && button('取消', () => setConfirm(false)),
        !account.view ? null : signedIn ? button(confirm ? '确认退出' : '退出登录', leave)
          : pending ? button('取消登录', () => cancel(attempt.id)) : button('登录 DeepSeek', start)] });
  }

  function SettingsTrigger({ original }) {
    const { enabled, open } = React.useContext(settings);
    const MoreIcon = host.primitives.IconEllipsisOutlineMedium ?? host.primitives.IconEllipsisOutlineRegular;
    return jsx('button', { ...original, disabled: !enabled, 'aria-expanded': open,
      title: open ? undefined : original['aria-label'],
      style: { ...original.style, fullWidth: true, flexGrow: false, height: 32, padding: [6, 12],
        gap: 8, radius: 12,
        flexDirection: 'row', justifyContent: 'flex-start', alignItems: 'center',
        hoverColor: host.token('--dsw-alias-interactive-bg-hover') },
      children: [
        jsx(MoreIcon, { size: 14, style: { flexNone: true, color: host.token('--dsw-alias-label-primary') } }, 'icon'),
        jsx('span', { style: { fontSize: 14, lineHeight: 20, color: host.token('--dsw-alias-label-primary') }, children: '更多' }, 'label'),
      ],
    });
  }

  function render(tag, props, key) {
    if (tag === 'button' && props.className?.split(/\s+/).includes('AnXs9G_trigger')) {
      return jsx(SettingsTrigger, { original: props }, key);
    }
    if (tag === 'div' && props.className?.split(/\s+/).includes('AnXs9G_triggerRow')) {
      return jsx(tag, { ...props, 'data-dshr-seat': sidebarSettingsSeat,
        style: { ...props.style, flexDirection: 'column', fullWidth: true, margin: [0] } }, key);
    }
    if (props['data-shortcut-modal'] === 'settings') {
      const [title, nav, header, options] = props.children;
      const column = (children, style) => jsx('div', { style: { flexDirection: 'column', minHeight: 0,
        heightFraction: 1, ...style }, children });
      return jsx(tag, { ...props, className: undefined, 'data-dshr-seat': 'workspace.settings',
        style: { flexDirection: 'row', fullWidth: true, heightFraction: 1, minHeight: 0 },
        children: [column([title, nav], { width: 188, flexNone: true, padding: [14],
          corners: [12, 0, 0, 12], backgroundColor: host.token('--dsw-alias-bg-layer-1') }),
          column([header, options], { flexGrow: true, minWidth: 0, padding: [14, 22] })] }, key);
    }
    if (props.className === 'AnXs9G_overlay') return props.children[1];
    if (props.className === 'AnXs9G_header') return jsx(tag, { ...props, style: {
      flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', fullWidth: true, height: 32, padding: [0], flexNone: true } }, key);
    if (props.className === 'AnXs9G_options') return jsx(tag, { ...props, style: {
      flexDirection: 'column', flexGrow: true, minHeight: 0, scroll: true, fullWidth: true } }, key);
    if (props.className === 'AnXs9G_close') return jsx(tag, { ...props, 'aria-label': t('close') }, key);
    if (props.className === 'AnXs9G_hiddenLabel') return null;
    return nativeItem(tag, props, key);
  }

  const client = host.load({
    'settings-general': '3fcd74dedc83bd1fc866bf1ec92d5ab2dd31a399fda20655c66fcd44a4fda411',
  }, {
    components: { ConnectionIndicator: () => null, useModalLayer: noop },
    services: {
      'react-dom': { createPortal: children => children },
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

  // The same locked launcher owns the modal. GPUI supplies the backdrop,
  // focus trap and clipping, so only the actual panel needs a native seat.
  function SettingsWindow({ view, generation, sessions }) {
    const instance = React.useMemo(() => {
      const active = () => view.state.getSnapshot().settingsGeneration === generation;
      const lifetime = new AbortController();
      const request = async (method, input = {}, signal = lifetime.signal) => {
        const unavailable = { ok: false, error: { code: 'unavailable', message: '设置页面已关闭。' } };
        if (!active() || lifetime.signal.aborted) return unavailable;
        const result = await host.requestAction(view, 'panelRequest', { generation, service: 'settings', method, input },
          { signal, cancelKind: 'cancelPanelRequest' });
        return active() && !lifetime.signal.aborted && result ? result : unavailable;
      };
      const remote = { $host: { isLoopback: false }, settings: {
        async describe() {
          const result = await request('describe');
          if (result.ok && active() && !lifetime.signal.aborted) {
            const enabled = result.enabled ?? [];
            const models = (operation, fields = {}) => request('models', { operation, ...fields });
            const changeKey = async (operation, ref, value) => {
              const result = await models(operation, { ref, value });
              if (result.ok) context.emit('credentials/record-updated', ref);
              return result;
            };
            const endpoints = { ...remote,
              llm: {
                listProviders: () => models('listProviders'),
                listConfigurableProviders: () => models('listConfigurableProviders'),
                discoverModels: (ns, request) => models('discoverModels', { ns, request }),
              },
              session: { modelCatalog: () => models('modelCatalog') },
              models: { catalog: () => models('modelCatalog'), initializeDefaultModel: () => request('initializeDefaultModel') },
              credentials: {
                describe: refs => models('describe', { refs }),
                set: (ref, value) => changeKey('set', ref, value),
                unset: ref => changeKey('unset', ref),
              },
            };
            if (enabled.includes('@deepseek-ai/dsh-client-ui-settings-account')) {
              const call = (operation, fields = {}) => request('account', { operation, ...fields });
              const clientCall = operation => ({ locale, timezoneOffsetSeconds }) =>
                call(operation, { client: { locale, timezoneOffsetSeconds } });
              endpoints.account = {
                getProfile: clientCall('getProfile'), getBalance: clientCall('getBalance'),
                startSignIn: clientCall('startSignIn'), signOut: clientCall('signOut'),
                cancelSignIn: id => call('cancelSignIn', { id }),
                hasRunningAccountTasks: () => request('accountTasks'),
                async *watch(signal) {
                  while (!signal.aborted) {
                    const result = await request('account', { operation: 'watch' }, signal);
                    if (signal.aborted) return;
                    if (!result.ok) throw Error('Account subscription ended');
                    yield result.value;
                  }
                },
              };
              endpoints.session.initializeDefaultModel = () => request('initializeDefaultModel');
            }
            if (enabled.includes('@deepseek-ai/dsh-host-plugin-inventory')) {
              endpoints.pluginInventory = { list: () => request('pluginInventory') };
            }
            if (enabled.includes('@deepseek-ai/dsh-client-ui-agent-preset') &&
                result.value.namespaces.some(row => row.ns === 'agent-preset-registry')) {
              endpoints.agentPresets = {
                list: () => request('agentPresets'),
                read: id => request('readPreset', { id }),
              };
              endpoints.settings = { ...remote.settings, update(ns, changes, revision) {
                if (ns !== 'agent-preset-registry' || typeof changes?.selectedDefault !== 'string') {
                  throw new Error('无效的默认预设');
                }
                const expected = revision ?? context.configForms.get(ns).getSnapshot().revision;
                return remote.settings.mutate(ns, [{ op: 'set', path: ['selectedDefault'],
                  value: changes.selectedDefault }], expected);
              } };
            }
            await mount(enabled, { slots, locale: context.locale, configForms: context.configForms,
              // This separate settings window owns no composer binding. Core
              // refreshes the input catalog without rewriting a running turn.
              sessions: { list: createSnapshotStore({ byId: {} }) },
              sharedSlots: { shortcuts: shortcutReference?.settings },
              uiResponsive: { useMediaQuery: () => false },
              settingsSchema: context.settingsSchema, remote: endpoints,
              theme: { getTheme: () => theme }, access: endpoints.account ? ['account/watch'] : [] });
          }
          return result;
        },
        async mutate(ns, ops, expectedRevision) {
          const result = await request('mutate', { ns, ops, expectedRevision });
          if (result.ok) context.emit('settings/document-updated', ns);
          return result;
        },
      } };
      const theme = { active: { colorScheme: view.state.getSnapshot().dark ? 'dark' : 'light' } };
      const slots = createSlots(name => name === sidebarSettingsSeat || name.startsWith('settings.'));
      const context = createClientContext({ slots, connection, remote, shortcuts: { catalog, register: () => noop },
        locale: { ...locale, ...createSnapshotStore({ active: 'zh', revision: 0 }) },
        remoteAccess: { whenAccess: (action, run) => action === 'settings/describe' ? run() : noop },
      });
      remote.$on = context.on;
      remote.$stream = ({ open, ended, carrierFailed }) => {
        const controller = new AbortController();
        const signal = AbortSignal.any([controller.signal, lifetime.signal]);
        return {
          dispose() { controller.abort(); },
          async *[Symbol.asyncIterator]() {
            let accepted = false;
            try {
              for await (const value of open(signal)) {
                if (signal.aborted) return;
                yield { value, generation, accept() { accepted = true; } };
              }
              if (!signal.aborted) throw ended(accepted);
            } catch (error) {
              if (!signal.aborted) carrierFailed(error);
            }
          },
        };
      };
      // GPUI doesn't apply GeneralSection's :has(...:empty) CSS rule.
      const list = context.slots.entriesOfSlot;
      context.slots.entriesOfSlot = name => name !== 'settings.general.group' ? list(name)
        : list(name).filter(({ options: { id } }) => id === 'general' || list('settings.general.group.' + id + '.item').length);
      const mount = surfaceGroup(host, context, false, packages => {
        const loaded = host.load(packages, {
          // GPUI lays out the keyed rows directly, without DOM transition measurements.
          components: {
            AnimatedRows: ({ className, children, resetKey }) => jsx('div', { className, children }, resetKey),
            useRowDragPreview: () => ({ start: noop, clear: () => true }),
            IconDragDotsFillRegular: () => jsx('span', { 'aria-hidden': true, children: '⠿' }),
          },
          globals: { structuredClone, ...((packages['settings-account'] || packages['settings-models']) && { dshDesktop: {} }) },
          windowGlobals: { location: { origin: host.document.baseURI } },
          services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: renderContribution, jsxs: renderContribution } },
        });
        if (loaded.has('settings-models')) {
          const models = loaded.get('settings-models');
          const onboarding = { get: () => false, subscribe: () => noop };
          loaded.set('settings-models', {
            ...models,
            apply: (ctx, config) => models.apply(ctx, config ?? { credentialOnboarding: onboarding }),
          });
        }
        return loaded;
      });
      installConfigForms(host, context);
      context.plugin(client);
      const entry = slots.get(sidebarSettingsSeat);
      const store = entry.descriptor.store.create();
      store.actions.open();
      const { hooks, ...actions } = entry.descriptor.inject();
      const close = () => {
        if (active()) host.emit(view, 'action', { operation: 'closePanel', id: 'settings', generation });
      };
      function SlotEntry({ row, props }) {
        const { descriptor, component } = row;
        const bindings = React.useMemo(() => {
          const store = descriptor.store?.create();
          const { hooks, ...injected } = descriptor.inject?.(store?.actions) ?? {};
          return { ...injected, ...bindClientHooks(hooks), renderSlot, t: injected.t ?? locale.bind(descriptor.locale),
            ...(store && { useStore: store.useStore, actions: store.actions }) };
        }, [row]);
        return jsx(component, { useDocumentPortal, ...props, ...bindings });
      }
      function Slot({ name, props, options }) {
        React.useSyncExternalStore(listener => slots.subscribe(name, listener), () => slots.getVersion(name));
        const key = options?.entryKey ?? options?.only;
        const list = slots.entries.some(row => row.descriptor.children?.[name]?.kind === 'list');
        if (key == null && (list || name === 'settings.general.item' || name === 'settings.models.footer' ||
            name.startsWith('settings.general.group.') && name.endsWith('.item'))) {
          const rows = slots.entriesOfSlot(name).sort((a, b) => a.descriptor.order - b.descriptor.order);
          const launcher = name === 'settings.general.item' && slots.get('settings.launcher');
          if (launcher) rows.unshift({ descriptor: { ...launcher.descriptor, id: 'account-actions' }, component: AccountActions });
          return rows.map(row => jsx(SlotEntry, { row, props }, row.descriptor.id));
        }
        const row = slots.get(name, key);
        return row ? jsx(SlotEntry, { row, props }, row.descriptor.id) : options?.fallback ?? null;
      }
      function renderSlot(name, props, options) {
        return name === 'settings.launcher' ? null : jsx(Slot, { name, props, options }, name);
      }
      function renderFactorySlot(name, props) {
        const factory = slots.factory(name);
        return factory ? jsx(factory.component, { ...props, renderSlot }, name) : null;
      }
      return { entry, mirror: context.configForms.describe(),
        dispose() { lifetime.abort(); context.dispose(); },
        props: { ...actions, ...bindClientHooks(hooks), wide: true, t, renderSlot, renderFactorySlot, useDocumentPortal, useStore: store.useStore,
          actions: { ...store.actions, close } } };
    }, [view, generation]);
    React.useEffect(() => instance.dispose, [instance]);
    const mirror = instance.mirror;
    const state = React.useSyncExternalStore(listener => mirror.subscribe(listener), () => mirror.getSnapshot());
    if (!state.view) return jsx('div', { 'data-dshr-seat': 'workspace.settings',
      style: { flexDirection: 'row', fullWidth: true, heightFraction: 1, alignItems: 'center', justifyContent: 'center',
        color: host.token('--dsw-alias-label-secondary') },
      children: state.error || '正在加载设置…' });
    return jsx(instance.entry.component, { ...instance.props, useSessions: select => select(sessions) });
  }

  return function renderSidebarSettings(view, snapshot) {
    const state = snapshot.sidebarSettings;
    if (!state) return null;
    const open = () => {
      const current = view.state.getSnapshot().sidebarSettings;
      if (current?.enabled && !current.open) host.emit(view, 'action', { operation: 'openDesktopSettings' });
    };
    const launcher = jsx(settings.Provider, { value: state, children: jsx(entry.component, {
      wide: true, t, renderSlot, useDocumentPortal,
      useStore: select => select({ open: false }),
      actions: { open, openSection: open, close: noop },
      useSessions: select => select(snapshot.sessions),
      useShortcuts: select => select(hooks.shortcuts.getSnapshot()),
      useSections: select => select(empty),
      useOnboardingSteps: select => select(empty),
      useDesktopUpdate: select => select(hooks.desktopUpdate.getSnapshot()),
      useConnectionState: select => select(connection.state.getSnapshot()),
    }) });
    return [!snapshot.sidebarNavigation?.collapsed && launcher, state.open && snapshot.settingsGeneration != null
      && jsx(SettingsWindow, { view, generation: snapshot.settingsGeneration, sessions: snapshot.sessions }, snapshot.settingsGeneration)];
  };
}
