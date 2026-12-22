import * as React from 'react';
import { createSlots, createSnapshotStore } from './react-host.mjs';

export const chatClientDigest = '53c73560432b4f0ba854239e4ce0056199e5d73d7484e1cc9a6d5c4358951273';
const overlay = 'shell.overlay';
const seat = 'chat.quota-notice';
const noop = () => {};

export function registerQuotaNotice(host, locale) {
  const slots = createSlots([overlay]);
  const eventSource = createSnapshotStore(null);
  const chatSettings = createSnapshotStore({});
  const connection = { state: createSnapshotStore(null) };
  const emptyTarget = createSnapshotStore(null);
  let loaded = null;
  let version = 0;
  const listeners = new Set();

  function ensureLoaded() {
    if (loaded) return loaded;
    let chat;
    const retained = createSnapshotStore({ retainedFacets: { conversation: 1 } });
    const ctx = {
      sessions: { retainInfo: () => retained, binding: () => binding },
      slots, locale,
      uiConversation: {
        events: { register: noop, registerFallback: noop },
        views: { register: noop },
        groups: { register: noop },
        binding: () => ({ target: () => emptyTarget }),
      },
      uiSession: { provide: service => { if (service.hooks.includes('chat')) chat = service; } },
      configForms: { get: () => chatSettings },
      get: name => name === 'connection' ? connection : undefined,
      effect: run => run() ?? noop,
      inject: noop,
    };
    host.load({ chat: chatClientDigest }, { services: { '@tanstack/react-virtual': {} } }).get('chat').apply(ctx);
    // The Workspace root covers every selected session. Feed only committed
    // appends to the original Chat subscription, independently of card history.
    const binding = { ctx, eventSource };
    chat.resolve(binding);
    const entry = slots.get(overlay, seat);
    const { hooks: { notice }, dismissNotice, keepNoticeOpen } = entry.descriptor.inject();
    const t = locale.bind(entry.descriptor.locale);
    loaded = { entry, notice, dismissNotice, keepNoticeOpen, t };
    version += 1;
    for (const listener of listeners) listener();
    return loaded;
  }

  function QuotaNotice() {
    React.useSyncExternalStore(
      listener => { listeners.add(listener); return () => listeners.delete(listener); },
      () => version,
    );
    if (!loaded) return null;
    const { entry, notice, dismissNotice, keepNoticeOpen, t } = loaded;
    return host.jsx('div', { 'data-dshr-seat': seat, children: host.jsx(entry.component, {
      useNotice: select => select(React.useSyncExternalStore(notice.subscribe, notice.getSnapshot)),
      dismissNotice, keepNoticeOpen, t,
      renderSlotChain: (_name, _owner, { fallback }) => fallback,
    }) });
  }

  return {
    QuotaNotice,
    append(event) {
      ensureLoaded();
      eventSource.set({ change: { kind: 'append', entries: [{ event }] } });
    },
  };
}
