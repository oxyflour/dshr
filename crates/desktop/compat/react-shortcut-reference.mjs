import * as React from 'react';
import { readShortcuts, platform as os } from './react-assets.mjs';
import { effectiveShortcuts, normalizeBinding, parseShortcutDefinitions,
  parseShortcutDocument, presentBinding } from 'dshr:shortcut-protocol';
import { createSlots, createSnapshotStore } from './react-host.mjs';

const overlay = 'shell.overlay';
const seat = 'shortcuts.reference';
const noop = () => {};
const platform = os === 'darwin' ? 'macos' : os === 'win32' ? 'windows' : 'linux';
const runtime = 'desktop';
const profile = `${runtime}:${platform}`;

// These commands are provided by the existing GPUI key bindings.
const application = [
  ['sidebar.left.toggle', '切换左侧栏', ['sidebar'], 'KeyB', ['control']],
  ['session.search', '搜索会话', ['search sessions'], 'KeyK', ['primary']],
  ['session.rename', '重命名会话', ['rename session'], 'KeyG', ['primary', 'alt']],
  ['session.fork', '分叉会话', ['fork session'], 'KeyF', ['primary', 'alt']],
  ['session.archive', '归档会话', ['archive session'], 'KeyA', ['primary', 'shift']],
  ['workspace.openLocal', '在应用中打开工作区', ['open workspace'], 'KeyO', ['primary', 'alt']],
].map(([id, label, aliases, code, modifiers]) => ({ id, label: () => label, aliases,
  defaults: { [profile]: { code, modifiers } } }));

const fixedInputs = [
  ['fixed.send', '发送消息', 'Enter', [], 'input'],
  ['fixed.newline', '换行', 'Enter', ['shift'], 'input'],
  ['fixed.alternateSend', '切换发送方式', 'Enter', ['primary'], 'input'],
  ['fixed.slash', '命令补全', 'Slash', [], 'input'],
  ['fixed.mention', '添加引用', 'Digit2', ['shift'], 'input'],
  ['fixed.approvalNext', '下一个审批选项', 'Tab', [], 'approval'],
  ['fixed.approvalPrevious', '上一个审批选项', 'Tab', ['shift'], 'approval'],
].map(([id, label, code, modifiers, group]) => {
  const binding = normalizeBinding({ code, modifiers }, platform);
  const keys = id === 'fixed.mention' ? ['@'] : presentBinding(binding, platform).keys;
  return { id, label, group, keys, bindings: [binding] };
});

export function registerShortcutReference(host, locale) {
  const { jsx } = host;
  const slots = createSlots(name => name === overlay ||
    (globalThis.dshrClients03 && name.startsWith('settings.general.')));
  const catalog = createSnapshotStore([]);
  const fixedCatalog = createSnapshotStore(fixedInputs);
  const config = createSnapshotStore({ status: 'loading', document: parseShortcutDocument(null) });
  const commands = new Map(application.map(item => [item.id, item]));
  let command;

  // CSS layout values that depend on the modal viewport or the native input.
  const layout = {
    St8tea_header: { width: undefined, fullWidth: true, height: 46, flexNone: true },
    St8tea_searchRow: { width: undefined, fullWidth: true, height: 60, flexNone: true },
    St8tea_searchField: { padding: [0, 14], flexDirection: 'row' },
    St8tea_search: { fullWidth: false, flexGrow: true, minWidth: 0, height: 26 },
    St8tea_list: { fullWidth: true, flexDirection: 'column' },
    St8tea_setting: { fullWidth: true, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 12 },
    St8tea_rows: { fullWidth: true, flexDirection: 'column' },
    St8tea_row: { fullWidth: true, flexDirection: 'row' },
    St8tea_commandLabel: { flexGrow: true, minWidth: 0 },
    St8tea_key: { flexNone: true, noWrap: true },
  };
  function render(tag, props, key) {
    if (['St8tea_rowButton', 'St8tea_rowActions', 'St8tea_footer'].includes(props.className)) return null;
    const base = tag === 'section' ? { fullWidth: true, flexDirection: 'column' }
      : tag === 'kbd' ? { flexNone: true, noWrap: true } : undefined;
    const style = layout[props.className];
    const merged = base || style ? { ...base, ...props.style, ...style } : props.style;
    const slot = tag === 'input' ? { 'data-dshr-native-slot': 'shortcut-search' } : {};
    return jsx(tag, { ...props, ...slot, ...(merged ? { style: merged } : {}) }, key);
  }

  const plugin = host.load({ shortcuts: '0227adc08d7345a8a4da07fd4baa21779bec35f8d1748df0e60159c400cea9f1' }, {
    components: {
      Modal: props => jsx(host.primitives.Modal, { ...props,
        layout: props.headless ? { height: undefined, heightFraction: 0.83, maxHeight: 600, maxWidth: 480 } : undefined }),
    },
    services: {
      'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
    },
  }).get('shortcuts');
  plugin.apply({ slots, locale, effect: run => run(), shortcuts: {
    platform, runtime, catalog, config, fixedCatalog,
    register(item) {
      command = item;
      commands.set(item.id, item);
      return noop;
    },
    registerFixed(item) {
      fixedCatalog.set([...fixedCatalog.getSnapshot(), { ...item, label: item.label(),
        bindings: item.bindings.map(binding => normalizeBinding(binding, platform)) }]);
      return noop;
    },
  } });
  const entry = slots.get(overlay, 'shortcuts');
  const instance = entry.descriptor.store.create();
  const props = entry.descriptor.inject();
  const t = locale.bind(entry.descriptor.locale);
  const use = store => select => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
  const definitions = parseShortcutDefinitions([
    ...[...commands.values()].map(({ id, defaults }) => ({ id, defaults })),
    ...fixedCatalog.getSnapshot().map(({ id, bindings }) => ({ id, defaults: {}, fixed: bindings })),
  ]);

  function publish(view, snapshot) {
    if (view !== host.current) return;
    catalog.set(effectiveShortcuts(definitions, snapshot.document, runtime, platform).map(row => {
      const { label, aliases } = commands.get(row.id);
      return { ...row, label: label(), aliases, ...presentBinding(row.binding, platform) };
    }));
    config.set(snapshot);
    host.emit(view, 'shortcutBindings', { bindings: catalog.getSnapshot()
      .filter(row => row.binding && row.issue === null)
      .map(({ id, binding, conflicts }) => ({ id, ...binding, blocked: conflicts.length > 0 })) });
  }

  return {
    catalog,
    settings: slots.entries.filter(row => row.descriptor.name.startsWith('settings.general.')),
    async open(view, home) {
      let document = 'read';
      try {
        const raw = home ? await readShortcuts(home) : null;
        document = parseShortcutDocument(raw);
      } catch (error) {
        if (error.code === 'ENOENT') document = parseShortcutDocument(null);
      }
      publish(view, typeof document === 'string'
        ? { document: config.getSnapshot().document, status: 'unreadable', error: document }
        : { document, status: 'ready' });
    },
    dispose: () => instance.actions.close(),
    toggle(modal) {
      const resolved = command.resolve({ modal: instance.getSnapshot().open ? 'shortcuts' : modal });
      if (resolved.status === 'handled') resolved.run();
    },
    render: () => jsx('div', { 'data-dshr-seat': seat, children: jsx(entry.component, {
      ...props, t, useStore: instance.useStore, actions: instance.actions,
      useCatalog: use(catalog), useConfig: use(config), useFixedCatalog: use(fixedCatalog),
    }) }, seat),
  };
}
