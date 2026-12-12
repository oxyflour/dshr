import * as React from 'react';
import { createSlots } from './react-host.mjs';

const slot = 'shell.overlay';
export const fileDragSeat = 'transcript-file-drag';

export function createFileDrag(host, locale) {
  const slots = createSlots([slot]);
  const pending = new Map();
  const desktop = {
    async prepare(source) {
      // These addresses identify already rendered images. Rust resolves the
      // original data when a physical drag starts, under the active session.
      if (source.kind !== 'resource' || !/^dshr-(tool|preview)-image:/.test(source.address)) {
        throw new Error('Unsupported native drag source');
      }
      return source.address;
    },
    cancel() {},
    release() {},
    start(source) {
      const view = host.current;
      const ticket = view?.dragTicket;
      if (!ticket || pending.has(ticket)) return Promise.resolve(false);
      return new Promise(resolve => {
        pending.set(ticket, resolve);
        host.emit(view, 'startImageDrag', { ticket, source });
      });
    },
  };
  let service;
  const plugin = host.load({ 'file-drag': '3af3763f4785ad7912a5c90e1747b05bccff1081b9aa79258669dc099e186665' },
    { globals: { dshDesktop: { protocolVersion: 1, fileDrag: desktop } } }).get('file-drag');
  plugin.apply({ slots, locale, provide(name, value) { if (name === 'fileDrag') service = value; }, effect: run => run() });
  const feedback = slots.get(slot, 'file-drag.feedback');
  const { hooks: { failure }, dismiss } = feedback.descriptor.inject();

  function Portal() {
    const current = React.useSyncExternalStore(failure.subscribe, failure.getSnapshot);
    return host.jsx('div', { 'data-dshr-seat': fileDragSeat, children: current && host.jsx('div', {
      'data-dshr-portal': true, style: { position: 'absolute', right: 24, bottom: 32,
        backgroundColor: host.token('--dsw-alias-bg-layer-2'), borderColor: host.token('--dsw-alias-border-l2'), radius: 8 },
      children: host.jsx(feedback.component, { useFailure: select => select(current), dismiss }),
    }) });
  }

  return { actions: service.actions, Portal,
    reply(ticket, started) {
      const resolve = pending.get(ticket);
      pending.delete(ticket);
      resolve?.(started);
    },
    clear() {
      for (const resolve of pending.values()) resolve(true);
      pending.clear();
      dismiss();
    },
  };
}
