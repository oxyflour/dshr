import { bindClientHooks } from './react-state.mjs';
import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createSlots } from './react-host.mjs';

const header = 'conversation.session.header.utilities';
const headerSeat = 'schedule.header';
const rowLeading = 'sidebar.session.row.leading';
const rowHover = 'sidebar.session.row.hover';
const turnTail = 'conversation.chat.turnTail';
const toast = 'shell.overlay';
const navbar = 'sidebar.panellist';
const noop = () => {};

export function registerScheduleCatalog(host, locale, { transcript = false, sessions, workspaces, notify } = {}) {
  const { jsx } = host;
  const menu = host.anchoredMenuAdapter({ seat: headerSeat,
    isTrigger: props => props['data-schedule-reminder-entry'] !== undefined, iconOnly: true });
  const deleting = new Map();
  // The original catalog also supplies other session rows, so a read or an
  // accepted deletion can finish while another row is selected.
  const request = async (view, operation, fields) => (
    await host.requestAction(view, operation, fields) ?? { ok: false }
  );

  const slots = createSlots([header, rowLeading, rowHover, toast, navbar, turnTail, ...(!transcript ? ['main', 'sidebar.right.pane.tab'] : [])]);
  let turnDefinition;
  const selection = () => host.current?.state?.getSnapshot().schedule?.main;
  const call = async (method, input = {}) => {
    const generation = selection();
    const unavailable = { ok: false, error: { code: 'unavailable' } };
    if (!generation) return unavailable;
    const result = await request(host.current, 'panelRequest', { generation, service: 'schedule', method, input });
    if (selection() !== generation || (!result.ok && !result.error)) return unavailable;
    return result;
  };
  const ctx = createClientContext({
    slots, locale,
    sessions: { list: sessions }, workspaces: { list: workspaces },
    uiWorkspace: {
      openSession: id => notify('openScheduledSession', { id, generation: selection() }),
      startSession: (_, { prompt }) => notify('startScheduleConversation', { prompt, generation: selection() }),
    },
    sidebarRight: { tabsIn: id => {
      const task = host.current?.state?.getSnapshot().schedule?.task;
      return task?.sessionId === id ? [task] : [];
    } },
    sidebarRightTabs: { register: noop }, uiConversation: { events: { register(definition) {
      if (definition.kind === 'schedule-created') turnDefinition = definition;
    } } },
    remoteAccess: { whenAccess: (name, register) => {
      if (name === 'schedule/catalog') return Array.from(register());
    } },
    remote: {
      schedule: {
        ...Object.fromEntries(['create', 'run', 'deliveryLimits', 'history', 'deleteInactive']
          .map(name => [name, input => call(name, input)])),
        async catalog() {
          if (!transcript) return request(host.current, 'readScheduleCatalog');
          return await host.invokeRequest(host.current, 'tools', 'scheduleCatalogRequest', {}) ?? { ok: false };
        },
        edit: input => {
          const { id, action } = input;
          const owner = deleting.get(id);
          if (!owner && !transcript && selection()) return call('edit', input);
          return action === 'delete' && owner ? request(owner.view, 'deleteScheduleTask', { task: id, session: owner.session })
            : Promise.resolve({ ok: false });
        },
      },
    },
  });
  ctx.remote.$on = ctx.on;

  const renderNode = (tag, props, key) => {
    if (props?.className?.split(/\s+/).includes('olCj9W_searchField')) {
      return menu.render(tag, { ...props, style: { ...props.style, borderWidth: 0, borderColor: undefined, padding: [0] } }, key);
    }
    return menu.render(tag, props, key);
  };
  ctx.plugin(host.load({ schedule: '6dbf8def0b985f33d585e10411bbc32024e8319b9669dd137acf7bfb075a38b7' }, {
    services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: renderNode, jsxs: renderNode } },
  }).get('schedule'));
  const catalog = slots.get(header, 'schedule-catalog');
  const clock = slots.get(rowLeading, 'schedule-mark');
  const hover = slots.get(rowHover, 'schedule-tasks');
  const created = slots.get(turnTail, 'schedule-created');
  const notice = slots.get(toast, 'schedule.delete-toast');
  const read = catalog.descriptor.inject('');
  const { hooks: { toast: toastSource }, dismiss } = notice.descriptor.inject();
  const { useCatalog, useToast } = bindClientHooks({ catalog: read.hooks.catalog, toast: toastSource });
  const useAccess = () => true;
  const useSession = select => select({ openState: 'open' });

  function Main({ task, generation }) {
    const entry = task ? slots.get('sidebar.right.pane.tab') : slots.get('main', 'schedules');
    const tab = task && { id: task.id, kind: 'scheduleTask', contentId: task.id,
      navigation: { params: task, revision: 1 }, actions: { close: () => notify('closePanel', { id: task.id, generation }) } };
    const store = React.useMemo(() => entry.descriptor.store.create(), []);
    const { hooks, ...actions } = React.useMemo(() => entry.descriptor.inject(), []);
    return jsx('div', { 'data-dshr-seat': 'workspace.main', style: { flexDirection: 'column', fullWidth: true, flexGrow: true, minHeight: 0 },
      children: jsx(entry.component, { ...actions, ...bindClientHooks({ ...hooks, sessions, workspaces }),
        sessionId: task?.sessionId, useTabInfo: () => ({ tab }),
        t: locale.bind(entry.descriptor.locale), useStore: store.useStore, actions: store.actions }) });
  }

  function Header({ view, session }) {
    const openTaskDetail = task => host.invoke(view, 'workspace', 'action', { operation: 'openScheduleTask', task, session });
    const onDelete = async task => {
      if (deleting.has(task)) return 'pending';
      const owner = { view, session };
      deleting.set(task, owner);
      try { return await read.onDelete(task); }
      finally { if (deleting.get(task) === owner) deleting.delete(task); }
    };
    return jsx(catalog.component, { sessionId: session, useSession, useAccess, useCatalog, openTaskDetail,
      onDelete, onRetry: read.onRetry, t: locale.bind(catalog.descriptor.locale) });
  }

  function Created({ view, card }) {
    const { turn, endSeq, events } = card.scheduleCreated;
    const data = React.useMemo(() => {
      const start = { event: { type: 'turn/start', data: { turn } } };
      let state = turnDefinition.start({}, start);
      for (const event of events) {
        if (turnDefinition.match(event)?.id === String(turn)) state = turnDefinition.update({ state }, { event });
      }
      return turnDefinition.buildLocationData({ state }, 'turn')?.value;
    }, [turn, events]);
    return jsx('div', { 'data-dshr-seat': card.key, children: jsx(created.component, {
      sessionId: view.session, seq: endSeq, turn: { end: { seq: endSeq }, data: new Map([['schedule-created', data]]) },
      useCatalog, onRetry: read.onRetry, openFile: noop,
      openTaskDetail: task => host.invoke(view, 'tools', 'scheduleTask', { card: card.key, task }),
      t: locale.bind(created.descriptor.locale),
    }) });
  }

  return {
    main: ({ task, main }) => jsx(Main, { task, generation: main }, String(main)),
    panel: slots.get(navbar, 'schedules'),
    Created,
    render(view, schedule) { return menu.mount(Header, view, schedule?.session); },
    mark(session) { return jsx(clock.component, { sessionId: session, useCatalog, t: locale.bind(clock.descriptor.locale) }); },
    hover(session) { return jsx(hover.component, { sessionId: session, useCatalog, t: locale.bind(hover.descriptor.locale) }); },
    toast() { return jsx('div', { 'data-dshr-seat': 'schedule.notice', children: jsx(notice.component, {
      useToast, dismiss, t: locale.bind(notice.descriptor.locale),
    }) }); },
    changed() { ctx.emit('schedule/changed'); },
    dispose(view) {
      for (const [id, owner] of deleting) if (owner.view === view) deleting.delete(id);
      dismiss();
    },
  };
}
