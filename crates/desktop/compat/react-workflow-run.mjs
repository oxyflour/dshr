import * as React from 'react';
import { createSlots } from './react-host.mjs';

const slot = 'conversation.chat.node';

export function registerWorkflowRun(host, locale) {
  const { jsx } = host;
  const slots = createSlots([slot]);
  let definition;
  host.load({ 'workflow-run': 'f5b6f241143ff82954ba47c087fd9779bb34289c93e1542827147e73bd9e6f3c' })
    .get('workflow-run').apply({ slots, locale, effect: run => run(),
      uiConversation: { events: { register(eventDefinition) { definition = eventDefinition; } } },
    });
  const entry = slots.get(slot, 'workflow-run');
  const t = locale.bind(entry.descriptor.locale);

  function project(key, events, abandoned) {
    const [event, ...updates] = events;
    if (!event) return null;
    const match = definition.match(event);
    if (match?.role !== 'start') return null;
    const location = abandoned ? { kind: 'turn', turn: { end: { data: { reason: { kind: 'interrupted' } } } } }
      : { kind: 'unresolved' };
    const start = { event, location };
    let state = definition.start({}, start);
    for (const event of updates) {
      const update = definition.match(event);
      if (update?.role === 'update' && update.id === match.id) {
        state = definition.update({ state }, { event });
      }
    }
    return definition.buildViewNode({ key, id: match.id, start, state });
  }

  return React.memo(function WorkflowRun({ view, card }) {
    const { events, view: { abandoned, activeMembers } } = card.workflowRun;
    const node = React.useMemo(() => project(card.key, events, abandoned), [card.key, events, abandoned]);
    const byId = Object.fromEntries(activeMembers.map(({ id }) => [id, { id, parentId: view.session }]));
    const projectionsBySession = Object.fromEntries(activeMembers.map(({ id, mode }) => [id, { values: { subagent: { mode } } }]));
    const statuses = new Map(activeMembers.map(({ id }) => [id, { running: true }]));
    const openSession = ({ parentSessionId, childSessionId }) => {
      if (parentSessionId === view.session && statuses.has(childSessionId)) {
        host.invoke(view, 'tools', 'workflowMember', { card: card.key, child: childSessionId });
      }
    };
    return jsx('div', { 'data-dshr-seat': card.key, style: { fullWidth: true },
      children: node && jsx(entry.component, {
        node, sessionId: view.session, t,
        useSessions: select => select({ byId, projectionsBySession }),
        useSessionStatus: select => select(statuses),
        openSession,
      }) });
  });
}
