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

export function registerScheduleCatalog(host, locale, { transcript = false } = {}) {
  const { jsx } = host;
  const menu = host.anchoredMenuAdapter({ seat: headerSeat,
    isTrigger: props => props['data-schedule-reminder-entry'] !== undefined, iconOnly: true });
  const deleting = new Map();
  // The original catalog also supplies other session rows, so a read or an
  // accepted deletion can finish while another row is selected.
  const request = async (view, operation, fields) => (
    await host.requestAction(view, operation, fields) ?? { ok: false }
  );

  const slots = createSlots([header, rowLeading, rowHover, toast, navbar, turnTail]);
  let turnDefinition;
  const ctx = createClientContext({
    slots, locale,
    sidebarRightTabs: { register: noop }, uiConversation: { events: { register(definition) {
      if (definition.kind === 'schedule-created') turnDefinition = definition;
    } } },
    remoteAccess: { whenAccess: (name, register) => {
      if (name === 'schedule/catalog') return Array.from(register());
    } },
    remote: {
      schedule: {
        async catalog() {
          if (!transcript) return request(host.current, 'readScheduleCatalog');
          return await host.request(host.current, 'scheduleCatalogRequest', {}) ?? { ok: false };
        },
        edit: ({ id, action }) => {
          const owner = deleting.get(id);
          return action === 'delete' && owner ? request(owner.view, 'deleteScheduleTask', { task: id, session: owner.session })
            : Promise.resolve({ ok: false });
        },
      },
    },
  });
  ctx.remote.$on = ctx.on;

  ctx.plugin(host.load({ schedule: 'a9efa840a95dfcdd3bbd7539ae79585d0113f956e25f688a5a0eb89077604d5d' }, {
    services: { 'react/jsx-runtime': { Fragment: React.Fragment, jsx: menu.render, jsxs: menu.render } },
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

  function Header({ view, session }) {
    const openTaskDetail = task => host.emit(view, 'action', { operation: 'openScheduleTask', task, session });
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
      openTaskDetail: task => host.emit(view, 'scheduleTask', { card: card.key, task }),
      t: locale.bind(created.descriptor.locale),
    }) });
  }

  return {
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
