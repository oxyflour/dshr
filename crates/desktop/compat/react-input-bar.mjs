import * as React from 'react';

const noop = () => {};
const unsubscribe = () => noop;

export function inputBarComponents(host) {
  return {
    // The browser observer measures CSS flex children to choose a compact row.
    // The native surface owns the actual width and performs this layout.
    Toast: ({ text }) => host.jsx('div', { role: 'status',
      style: { padding: [6, 10], radius: 8, backgroundColor: host.token('--dsw-alias-bg-layer-2') },
      children: text }),
  };
}

export function registerInputBar(host, slot, locale) {
  const { jsx } = host;
  const t = locale.bind(slot.descriptor.locale);
  const native = (name, style) => jsx('div', { 'data-dshr-native-slot': name, style });
  return function InputBar({ view, snapshot, attachments, uploads, addFiles, renderAttachments, renderPlan }) {
    const action = (operation, mode) => host.emit(view, 'barAction', {
      operation, mode, draft: snapshot.draft,
    });
    const keyboard = {
      editor: null,
      bindFilePicker: unsubscribe,
      caretSpan: () => ({}),
      submit: mode => action('submit', mode),
    };
    const input = { draft: snapshot.draft, attachmentIds: attachments.map(file => file.id),
      phase: snapshot.submitting ? 'sending' : 'plain', queue: [] };
    // The attachment slot consumes the existing native draft projection. The
    // original input bar uses that same projection to gate submission.
    const session = { running: snapshot.running, pendingSubmissions: [], openState: 'open',
      promptError: null, subagent: null, removed: false };
    const projections = {
      plan: snapshot.plan ?? undefined,
      conversationContinuation: snapshot.canContinue ? 0 : undefined,
      contextPressure: snapshot.context?.pressure,
      contextBreakdown: snapshot.context?.breakdown,
    };
    const renderSlot = (name, props) => {
      switch (name) {
        case 'conversation.input.attachments':
          return renderAttachments(props);
        case 'conversation.input.plan':
          return renderPlan(props);
        case 'conversation.input.model':
          return native('model');
        case 'conversation.input.permission':
          return native('permission');
        case 'conversation.composer.dock':
          // DSH-ADAPT[composer-inset] 原包 .root:not(.hero) > .dock 以内容盒保留 22px。
          // 宿主未解析此组合选择器。外层原包已提供上下各 4px，较高的统计内容可继续撑开。
          return native('statistics', snapshot.blank ? undefined : { minHeight: 22 });
        default:
          return null;
      }
    };
    return jsx(slot.component, {
      useMobile: () => false, useDocumentPortal: () => host.DocumentPortal,
      t, variant: snapshot.blank ? 'hero' : 'composer', occurrence: 'main', sessionId: view.session,
      blocked: snapshot.enabled ? undefined : 'readonly',
      useInput: select => select(input),
      inputActions: { pruneAttachments: noop },
      keyboard, addFiles: snapshot.acceptsFiles ? addFiles : undefined,
      removeAttachment: id => host.emit(view, 'remove', { id }),
      retryFileUpload: id => host.emit(view, 'retry', { id }),
      resolveDraftAttachments: () => attachments, registerFileIntake: unsubscribe,
      toggleCommandMenu: () => action('commands'),
      stop: snapshot.stopping ? undefined : () => action('stop'),
      retry: () => action('continue'),
      useSession: select => select(session),
      useProjection: (name, select) => select ? select(projections[name]) : projections[name],
      useMenuLauncher: select => select(snapshot.commandMenu ? 'command' : null),
      useBusyEnter: select => select(snapshot.busyEnter),
      useFileUploads: select => select(uploads),
      useNotices: select => select(null),
      useLexicon: select => select({}),
      useStopShortcut: select => select([]),
      useAccess: () => true,
      renderSlot,
      renderSlotChain: (_name, _props, options) => options?.fallback ?? options?.children ?? null,
    });
  };
}
