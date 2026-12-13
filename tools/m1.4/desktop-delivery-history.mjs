import { completedTextHistory, historyTime } from '../m0.5/session-history-fixture.mjs';

export function deliveryHistory(turns, standard = false) {
  // The release appends a system prompt on wake. Its v4 reader requires
  // an existing protected head if previous turns already have a surface.
  const events = completedTextHistory(turns);
  events.splice(2, 0, { type: 'system/message', surfaceOp: 'append', data: { turn: 1, step: 1,
    message: { role: 'system', id: 'delivery-head', source: { kind: 'system-prompt' },
      content: [{ type: 'text', text: 'Delivery history.' }] } } });
  if (standard) events.unshift({ type: 'agent-preset/selected', data: { agentPreset: 'standard' } });
  events.forEach((event, seq) => Object.assign(event, { seq, time: historyTime + seq }));
  return events;
}
