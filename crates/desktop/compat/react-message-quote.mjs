import * as React from 'react';
import { createLocale, createSlots, createSnapshotStore } from './react-host.mjs';

export const quoteSeat = 'transcript-quote';

export function createMessageQuote(host) {
  const interactionSeat = 'conversation.chat.text-interaction';
  const slots = createSlots([interactionSeat]);
  const locale = createLocale();
  const shown = createSnapshotStore(null);
  let interaction;
  const session = { removed: false, subagent: null };
  const useSession = select => select(session);
  host.load({ quotes: { name: '@deepseek-ai/dsh-message-quotes',
    digest: '7f2221a6f9a675ac043fe45f73e9696759fd38e830317bce6d566d0a8935e643' } }).get('quotes').apply({
    slots, locale, sessions: { binding: id => id === host.current?.session
      ? { session: { getSnapshot: () => session } } : undefined },
    effect: run => run(), uiConversation: { userText: { register() {} },
      interactions: { register(definition) { interaction = definition; } } },
  });
  const entry = slots.get(interactionSeat, 'quote');
  const t = locale.bind(entry.descriptor.locale);

  function show(view, { selection, text }) {
    if (!view.messageQuotes || !text.trim()) return;
    const record = { selection, text };
    interaction.onInteraction({ sessionId: view.session, trigger: 'selection',
      readText: () => text, open: () => shown.set(record) });
  }

  function dismiss(view, record = shown.getSnapshot()) {
    if (!record || record !== shown.getSnapshot()) return;
    host.emit(view, 'quoteDismiss', { selection: record.selection });
    shown.set(null);
  }

  function Portal({ view }) {
    const record = React.useSyncExternalStore(shown.subscribe, shown.getSnapshot);
    return host.jsx('div', { 'data-dshr-seat': quoteSeat, children: record && host.jsx('div', {
      'data-dshr-portal': true, style: { positionAnchor: quoteSeat },
      children: host.jsx(entry.component, {
        t, useSession, dismiss: () => dismiss(view, record), clearSelection() {},
        renderSlot: (_name, _props, options) => options?.fallback ?? null,
        readText: () => record === shown.getSnapshot() ? record.text : null,
        inputActions: { insertQuote: text => {
          if (record !== shown.getSnapshot() || text !== record.text) return false;
          host.emit(view, 'quoteInsert', { selection: record.selection });
          return true;
        } },
      }),
    }) });
  }

  return { Portal, show, dismiss, clear: () => shown.set(null) };
}
