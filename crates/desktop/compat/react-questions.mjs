import { createClientContext } from './react-client-context.mjs';
import * as React from 'react';
import { bindStore, createLocale, createSlots, createSnapshotStore } from './react-host.mjs';

const packages = {
  'user-questions': '9d634d235ec9f5a9b249cfef4e1590de6e07b7ca38dfbbdb5e27b1f082b44b37',
  plan: 'a3b7d149f8f2cfe2fe7a8325295353315d5f1c63e42e64466980fcb5b06b1ef8',
};
const noop = () => {};
const unused = () => noop;
export function createQuestionClient(host) {
  const { jsx, primitives, emit } = host;
  const clients = host.load(packages, {
    components: {
      extractMarkdownPlainText: (_text, { mode }) => mode === 'first-line'
        ? host.current?.title ?? '' : host.current?.description ?? '',
    },
  });

  function show(message) {
    const view = host.open(message, { replies: new Map() });
    view.disposers.push(() => {
      for (const finish of view.replies.values()) finish(false, 'Question closed');
      view.replies.clear();
    });
    const { request, session, continued, plan } = view;
    const pending = createSnapshotStore(undefined);
    const active = createSnapshotStore(continued ? { active: [{ ...request, state: 'continued' }] } : undefined);
    const list = createSnapshotStore({ byId: { [session]: { id: session } } });
    const slots = createSlots();
    const locale = createLocale({ fallback: {
      submit: '提交', submitting: '正在提交…', copy: '复制', copied: '已复制',
    } });
    let receipt = 0;
    const ctx = createClientContext({
      sessions: { scopeOf: () => session, list, subagentAddress: () => undefined,
        binding: () => ({ session: { projections: { faceOf: key => key === 'userQuestions' ? active : createSnapshotStore(undefined) } } }) },
      locale,
      uiSession: { registerPendingInteraction: () => (card, _delegate) => {
        pending.set(card);
        return () => {
          if (pending.getSnapshot() === card) {
            pending.set(undefined);
            if (!view.settled && request.keyed && !plan) emit(view, 'dismiss');
          }
        };
      } },
      slots,
      reflect: { provide: unused },
      uiConversation: { events: { register: unused } },
      resources: { register: unused },
      sidebarRightTabs: { register: unused },
      sidebarRight: { openResource: (address, options) => view.openPreview?.({ address, params: options?.params }) },
      remote: { userQuestions: {
        answer: (_session, _call, answer) => new Promise(resolve => {
          const id = ++receipt;
          view.replies.set(id, (ok, text) => resolve(ok ? { ok: true, value: true } : { ok: false, error: { message: text } }));
          emit(view, 'answer', { receipt: id, answers: answer.answers });
        }),
        attachWait(_session, _call, signal) {
          return { dispose: noop, async *[Symbol.asyncIterator]() {
            yield { remainingMs: request.remainingMs };
            if (!signal.aborted) await new Promise(resolve => signal.addEventListener('abort', resolve, { once: true }));
          } };
        },
      } },
    }, view);
    ctx.remote.$on = ctx.handle;
    ctx.plugin(clients.get('user-questions'));
    if (plan && view.preview) ctx.plugin(clients.get('plan'));
    const composer = slots.get('conversation.composer');
    // The original Client assigns an ephemeral key to blocking requests.
    // It uses the session and call ID only for keyed and continued requests.
    const requestKey = () => pending.getSnapshot()?.key
      ?? (continued ? 'question:' + session + ':' + request.callId : undefined);
    const draftStore = bindStore(composer.descriptor.store, snapshot => {
      const progress = snapshot.progressByRequest[requestKey()];
      if (progress) emit(view, 'draft', { progress });
    });
    if (message.progress) {
      const restore = () => {
        const key = requestKey();
        if (key === undefined) return false;
        draftStore.actions.replace(key, message.progress);
        return true;
      };
      if (!restore()) {
        const stop = pending.subscribe(() => { if (restore()) stop(); });
        view.disposers.push(stop);
      }
    }
    const previewAction = slots.get('conversation.plan-review.actions');
    const previewStore = previewAction && bindStore(previewAction.descriptor.store);
    if (!continued) {
      ctx.request('user-questions/request', {}, {
        questions: request.questions, signal: view.abort.signal,
        wait: !plan && request.keyed ? { callId: request.callId, timed: request.remainingMs !== undefined } : undefined,
      }, noop).then(answer => {
        view.settled = true;
        if (answer) emit(view, 'answer', { answers: answer.answers });
      }, error => {
        if (error.code === 'ASK_CANCELLED') {
          view.settled = true;
          emit(view, 'cancel');
        } else if (error.code === 'ASK_TIMED_OUT') {
          view.settled = true;
          emit(view, 'expire');
        } else if (!view.abort.signal.aborted) {
          emit(view, 'error', { text: error.message });
        }
      });
    }

    function Card() {
      const card = React.useSyncExternalStore(pending.subscribe, pending.getSnapshot);
      const [navigation, navigate] = React.useState();
      view.openPreview = navigate;
      const matched = composer.descriptor.select({ pendingInteraction: card });
      if (!matched) return null;
      const panel = React.createElement(composer.component, {
        matched, ...draftStore, t: locale.bind(composer.descriptor.locale),
        useQuestionCard: (_key, select) => select(React.useSyncExternalStore(card.subscribe, card.getSnapshot)),
        renderSlot: (slot, props) => slot === 'conversation.plan-review.actions' && previewAction
          ? React.createElement(previewAction.component, {
            ...props, ...previewStore, ...previewAction.descriptor.inject(session),
            useSidebarMounted: () => false, t: locale.bind(previewAction.descriptor.locale),
          }) : null,
      });
      const preview = slots.get('sidebar.right.pane.tab');
      return jsx('div', { style: { fullWidth: true, flexDirection: 'column', gap: 6 }, children: [
        navigation && jsx(primitives.Panel, { closeLabel: '关闭计划预览', onClose: () => navigate(undefined),
          children: React.createElement(preview.component, {
            useTabInfo: () => ({ tab: { navigation } }),
            useResource: () => ({ status: 'ready', value: { title: view.title, markdown: view.markdown, callId: request.callId } }),
            t: locale.bind(preview.descriptor.locale),
          }),
        }, 'preview'),
        panel,
      ] });
    }
    host.mount(view, React.createElement(Card));
  }

  return {
    receive(message) {
      if (message.kind === 'show') return show(message);
      if (message.kind === 'hide') return host.close();
      const view = host.current;
      if (!view || view.serial !== message.serial) return;
      if (message.kind === 'receipt') {
        view.replies.get(message.receipt)?.(message.accepted, message.text);
        view.replies.delete(message.receipt);
      } else {
        host.dispatch(view, message);
      }
    },
  };
}
