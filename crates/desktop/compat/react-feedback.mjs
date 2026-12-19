import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { createLocale, createSlots } from './react-host.mjs';

export const feedbackSeat = 'feedback';
export const feedbackActions = 'conversation.chat.assistant-actions';
const overlay = 'conversation.input.overlay';
const unavailable = { ok: false, error: { code: 'gateway/service-unavailable' } };

export function createFeedbackClient(host) {
  const { jsx } = host;
  const plugin = host.load({ 'message-feedback': 'ddf94aa006e9ff7a123c58a818a74736355fe1b79a54b0db910ecdc5bad765d1' })
    .get('message-feedback');

  function mount(view) {
    const locale = createLocale({ fallback: { close: '关闭', submit: '提交', submitting: '正在提交…' } });
    const slots = createSlots([feedbackActions, overlay]);
    const call = operation => async args => {
      if (args.sessionId !== view.session) return unavailable;
      return await host.invokeRequest(view, 'feedback', 'request', { operation, args }) ?? unavailable;
    };
    const context = createClientContext({
      locale, slots,
      sessions: {
        async using(session, { signal }, action) {
          const live = () => host.current === view && session === view.session && !signal.aborted;
          if (!live()) return unavailable;
          const value = await action();
          return live() ? value : unavailable;
        },
      },
      remote: { messageFeedback: { list: call('list'), put: call('put'), delete: call('delete') },
        sessionFeedback: { record: call('record') } },
    }, view);
    context.plugin(plugin);
    const actions = slots.get(feedbackActions, 'feedback');
    const dialog = slots.get(overlay, 'feedback-dialog');
    const { hooks: { feedback }, ...actionProps } = actions.descriptor.inject(view.session);
    const { hooks: { dialog: state }, ...dialogProps } = dialog.descriptor.inject(view.session);
    const useStore = (store, select) => select(React.useSyncExternalStore(store.subscribe, store.getSnapshot));
    return {
      action(props, savedRating) {
        const seed = savedRating ? new Map([[props.messageId, { rating: savedRating }]]) : new Map();
        return jsx(actions.component, { ...props, ...actionProps, useAccess: () => true,
          useFeedback: select => useStore(feedback, snapshot => select(
            snapshot.status === 'cold' ? { ...snapshot, items: seed } : snapshot)),
          t: locale.bind(actions.descriptor.locale) });
      },
      Portal() { return jsx('div', { 'data-dshr-seat': feedbackSeat, children: jsx(dialog.component, {
        ...dialogProps, useDialog: select => useStore(state, select), t: locale.bind(dialog.descriptor.locale),
      }) }); },
      show() { context.feedbackUi.openSession(view.session); },
      async message(messageId, rating) {
        await actionProps.ensure();
        if (host.current !== view) return;
        if (actionProps.current(messageId)?.rating === rating) {
          const result = await actionProps.retract(messageId, rating);
          if (!result.ok && host.current === view) actionProps.openDialog(messageId, rating);
        } else actionProps.openDialog(messageId, rating);
      },
      refresh() { context.emit('connection/reset'); },
    };
  }
  return { mount };
}
