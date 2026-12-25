import { createSlotRenderer } from './react-slots.mjs';
import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createLocale, createSlots } from './react-host.mjs';

const packages = { approval: 'd4aa778b0e978b63d38feb233764e690323358c50da9d0ffceb85590310d6b0e' };

export function createApprovalClient(host) {
  const { jsx, emit } = host;
  const plugin = host.load(packages).get('approval');
  function show(message) {
    const view = host.open(message);
    const slots = createSlots();
    const locale = createLocale();
    const ctx = createClientContext({
      slots, locale, remote: {},
      sessions: { scopeOf: owner => owner.session },
      uiSession: {
        registerPendingInteraction: () => interaction => {
          view.pending = interaction;
          return () => {
            if (view.pending === interaction) view.pending = undefined;
          };
        },
      },
    }, view);
    ctx.remote.$on = ctx.handle;
    ctx.plugin(plugin);
    const request = ctx.request('approval/request', { session: view.session }, {
      toolName: view.tool,
      callId: view.callId,
      reason: view.reason,
      signal: view.abort.signal,
    }, () => undefined);
    request.then(decision => {
      if (decision === 'allowed-once' || decision === 'rejected') host.invoke(view, 'approval', 'decision', { decision });
    }).catch(error => {
      if (!view.abort.signal.aborted) emit(view, 'error', { text: error.message });
    });
    const { descriptor, component: Panel } = slots.get('conversation.composer');
    const matched = descriptor.select({ pendingInteraction: view.pending });
    if (!matched) throw new Error('Original approval Slot did not select the request');
    const { renderFactorySlot } = createSlotRenderer(jsx, slots, {
      locale, bindFactory: () => ({ useDocumentPortal: () => React.Fragment,
        renderSlot: () => view.detail || null }),
    });
    host.mount(view, React.createElement(Panel, {
      matched,
      useDocumentPortal: () => React.Fragment,
      t: locale.bind(descriptor.locale),
      resolveReason: locale.resolveText,
      renderFactorySlot,
    }));
  }

  return {
    receive(message) {
      if (message.kind === 'show') return show(message);
      if (message.kind === 'hide') return host.close();
      if (host.current && message.kind === 'event') return host.dispatch(host.current, message);
    },
  };
}
