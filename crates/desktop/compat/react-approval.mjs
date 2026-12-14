import { createSlotRenderer } from './react-slots.mjs';
import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createLocale, createSlots } from './react-host.mjs';

const packages = { approval: '8d6621cf7cf7b9d5ffbb1396e123bbe891026cf31509cd741d0e32a76233a99b' };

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
      if (decision === 'allowed-once' || decision === 'rejected') emit(view, 'decision', { decision });
    }).catch(error => {
      if (!view.abort.signal.aborted) emit(view, 'error', { text: error.message });
    });
    const { descriptor, component: Panel } = slots.get('conversation.composer');
    const matched = descriptor.select({ pendingInteraction: view.pending });
    if (!matched) throw new Error('Original approval Slot did not select the request');
    const { renderFactorySlot } = createSlotRenderer(jsx, slots, {
      locale, bindFactory: () => ({ useDocumentPortal: () => React.Fragment,
        renderSlot: () => view.detail ? jsx('div', { children: view.detail }) : null }),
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
