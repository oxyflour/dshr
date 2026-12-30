import * as React from 'react';
import { bindStore, createSlots } from './react-host.mjs';
import { registerConversationClient } from './react-work-docks.mjs';
import { brandFrameSlot } from './react-brand-frame.mjs';

export const composerWorkspaceSeat = 'conversation.hero.workspace';
export const composerWorkspaceAnchor = 'composer-workspace-picker';
const welcomeSeat = 'conversation.hero.welcome';
export const sessionHeaderSeat = 'conversation.session.header';
const titleSeat = 'conversation.session.header.title';
const directoryFlow = composerWorkspaceSeat + '.directoryFlow';
const unavailable = '当前无法选择工作区。';
const noop = () => null;

export function registerWorkspacePicker(host, archive, ctx, { selectWorkspaces, selectSessions, brandFrame }) {
  const { jsx } = host;
  const workspace = ctx.slots.get(composerWorkspaceSeat);
  const { createWorkspace, hooks } = workspace.descriptor.inject();
  const t = ctx.locale.bind(workspace.descriptor.locale);
  const selectSnapshot = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
  const submit = async (view, operation, fields) => {
    const result = await host.requestAction(view, operation, fields, { session: fields.session });
    if (result?.error) throw new Error(result.error);
    return result?.path ?? null;
  };
  const native = host.load({ 'directory-picker-native': 'e956d08857b7d8c5aa3ad9d9d6c6a1d50416ce6e70c27a81403347197dcbfa75' });
  native.get('directory-picker-native').apply({
    ...ctx,
    remoteAccess: { whenAccess: (_, run) => run() },
    uiWorkspace: {
      pickDirectory() {
        const view = host.current;
        const picker = view?.state.getSnapshot().composerWorkspace;
        if (!picker?.enabled) return Promise.reject(new Error(unavailable));
        return submit(view, 'pickComposerDirectory', { session: picker.session });
      },
    },
  });
  const factory = ctx.slots.factory('directory.browser.native');
  if (factory) ctx.slots.register({ name: directoryFlow, inject: factory.descriptor.inject }, factory.component);
  const flow = ctx.slots.get(directoryFlow);
  const flowProps = flow.descriptor.inject();
  const renderFlow = (name, owner) => name === directoryFlow ? jsx(flow.component, { ...owner, ...flowProps }) : null;

  const homeState = React.createContext(null);
  function Welcome({ children }) {
    return React.useContext(homeState).welcome ? children : null;
  }

  function Chip(props) {
    const { enabled } = React.useContext(homeState);
    return jsx('button', { ...props, disabled: !enabled,
      style: { ...props.style, anchorName: composerWorkspaceAnchor },
    });
  }

  function render(tag, props, key) {
    const classes = props.className?.split(/\s+/) ?? [];
    // History, the input bar and the preset have independent mounts in GPUI.
    if (classes.includes('an3WzG_composerStack')) {
      const [hero, workspaceRow] = props.children;
      return jsx(React.Fragment, { children: [jsx(Welcome, { children: hero }, 'welcome'), workspaceRow] }, key);
    }
    if (classes.includes('WOwLGG_root')) {
      return jsx(tag, { ...props, 'data-dshr-seat': welcomeSeat,
        style: { fullWidth: true, heightFraction: null, justifyContent: 'center', alignItems: 'center' } }, key);
    }
    if (classes.includes('an3WzG_heroWorkspaceRow')) {
      return jsx(tag, { ...props, 'data-dshr-seat': composerWorkspaceSeat,
        style: { ...props.style, fullWidth: false, padding: [0], margin: [0] } }, key);
    }
    if (tag === 'button' && classes.includes('WOwLGG_workspace')) return jsx(Chip, props, key);
    return jsx(tag, props, key);
  }

  const conversationSlots = createSlots();
  const { locale: contentLocale } = registerConversationClient(host, conversationSlots, archive, undefined, {}, {
    'react/jsx-runtime': { Fragment: React.Fragment, jsx: render, jsxs: render },
  });
  const content = conversationSlots.factory('conversation.content');
  const contentText = contentLocale.bind(content.descriptor.locale);
  const header = conversationSlots.get('conversation.session.header');
  const headerText = contentLocale.bind(header.descriptor.locale);
  const noSession = select => select(undefined);
  const noStatus = select => select(new Map());

  function SessionTitle({ view, snapshot, headerState, slotRenderers }) {
    const session = snapshot?.session ?? headerState?.session;
    const title = snapshot?.title ?? '';
    const rename = Boolean(snapshot?.rename);
    const hideChrome = Boolean(headerState?.hideChrome);
    const tabs = React.useMemo(() => (headerState?.tabs
      ? [{ id: 'chat', label: '对话' }, { id: 'trajectory', label: '轨迹' }]
      : [{ id: 'chat', label: '对话' }]), [headerState?.tabs]);
    const store = React.useMemo(() => bindStore(header.descriptor.store), [session]);
    const { hooks, ...services } = React.useMemo(() => header.descriptor.inject(session, store.actions), [session, store]);
    const useContextMenu = () => ({ getTriggerProps: ({ value }) => ({
      onDoubleClick: rename && value.sessionId === session ? () => {
        const current = view.state.getSnapshot().sessionTitle;
        if (host.current === view && current?.session === session && current.rename) {
          host.invoke(view, 'workspace', 'action', { operation: 'sessionHeaderAction', session, action: 'rename' });
        }
      } : undefined,
    }) });
    const selectView = id => {
      if (id === 'trajectory' && !headerState?.trajectoryEnabled) return;
      if (headerState && id !== headerState.view) {
        host.invoke(view, 'workspace', 'action', { operation: 'selectTranscriptView', session, view: id });
      }
    };
    const renderHeaderSlot = (name, owner, options) => {
      if (slotRenderers) {
        if (name === 'conversation.session.header.utilities') return slotRenderers.utilities?.() ?? null;
        if (name === 'conversation.session.header.corner') return slotRenderers.corner?.() ?? null;
        if (name === 'conversation.session.header.views.actions') return slotRenderers.viewsActions?.(owner) ?? null;
        if (name === 'conversation.session.header.actions') return slotRenderers.actions?.() ?? null;
      }
      return options?.fallback ?? null;
    };
    const renderHeaderFactory = (name, owner) => {
      if (name === 'contextMenu.button' && owner?.target?.kind === 'sessionHeader' && slotRenderers?.moreMenu) {
        return slotRenderers.moreMenu();
      }
      return null;
    };
    const headerNode = jsx(header.component, {
      ...services, sessionId: session, hideChrome, t: headerText,
      useStore: select => select({ view: headerState?.view ?? 'chat' }),
      selectView,
      useContextMenu,
      useSessions: select => select({ byId: session ? { [session]: { id: session, displayTitle: title } } : {} }),
      useConversationViews: select => select(headerState ? tabs : selectSnapshot(hooks.conversationViews, v => v)),
      useEntryPins: select => selectSnapshot(hooks.entryPins, select),
      useEntryActions: select => selectSnapshot(hooks.entryActions, select),
      renderSlot: renderHeaderSlot,
      renderFactorySlot: renderHeaderFactory,
    });
    if (!headerState) {
      return jsx('div', { 'data-dshr-seat': titleSeat, children: headerNode });
    }
    return jsx('div', {
      'data-dshr-seat': sessionHeaderSeat,
      className: hideChrome ? 'an3WzG_header an3WzG_headerBlank' : 'an3WzG_header',
      style: { flexDirection: 'column', fullWidth: true },
      children: jsx('div', { 'data-dshr-seat': titleSeat, style: { flexDirection: 'column', fullWidth: true }, children: headerNode }),
    });
  }

  function Picker({ view, picker, selected, welcome }) {
    const renderSlot = (name, owner, fallback) => {
      if (name === brandFrameSlot) {
        return welcome ? jsx(brandFrame, { ...owner, children: fallback.children }) : fallback.children;
      }
      if (name === 'conversation.hero.brand.mark') return fallback.fallback;
      if (name === 'conversation.hero.headline') return fallback.children;
      if (name !== composerWorkspaceSeat) return null;
      return jsx(workspace.component, { ...owner, t, useWorkspaces: selectWorkspaces, createWorkspace,
        useDirectoryFlow: select => selectSnapshot(hooks.directoryFlow, select), renderSlot: renderFlow });
    };
    const selectWorkspace = id => submit(view, 'selectComposerWorkspace', { session: picker.session, id });
    return jsx(homeState.Provider, { value: { enabled: picker.enabled, welcome }, children: jsx(content.component, {
      phase: 'empty', hero: true, variant: 'main', sessionId: selected ?? undefined,
      useSession: noSession, useInput: noSession, useComposerBlock: noSession,
      useWorkspaceMark: select => select(false),
      useSessionStatus: noStatus, useSessions: selectSessions, useWorkspaces: selectWorkspaces,
      renderSlot, renderSlotChain: (_, __, opts) => opts.fallback, useFactorySlot: () => noop,
      selectWorkspace, onWorkspaceSelected: selectWorkspace, t: contentText,
    }) });
  }

  return {
    headerMoreLabel: contentText('header.more'),
    renderSessionTitle(view, snapshot, slotRenderers) {
      const title = snapshot.sessionTitle;
      const headerState = snapshot.sessionHeader;
      if (headerState && headerState.session === snapshot.selected) {
        return jsx(SessionTitle, { view, snapshot: title?.session === snapshot.selected ? title : null, headerState, slotRenderers }, sessionHeaderSeat);
      }
      return title && title.session === snapshot.selected
        ? jsx(SessionTitle, { view, snapshot: title }, titleSeat) : null;
    },
    render(view, snapshot) {
      const picker = snapshot.composerWorkspace;
      return picker && jsx(Picker, { view, picker, selected: snapshot.selected, welcome: snapshot.emptyHero === true }, picker.session ?? 'empty');
    },
  };
}
