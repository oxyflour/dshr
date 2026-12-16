import * as React from 'react';
import { createLocale, createSlots, createSnapshotStore } from './react-host.mjs';
import { inputBarComponents, registerInputBar } from './react-input-bar.mjs';
import { registerWorkDocks } from './react-work-docks.mjs';
import { draftDecorations } from './react-draft-decorations.mjs';
import { goalClientDigest } from './react-goal.mjs';

const goalSeat = 'conversation.input.dock';
const attachmentSeat = 'conversation.input.attachments';
const planSeat = 'conversation.input.plan';
const ignore = () => {};
const attachmentLabels = {
  'attachment.dropTitle': '将文件拖放到此处', 'attachment.dropBlocked': '当前无法添加附件',
  'attachment.pending': '待发送附件', 'attachment.scrollLeft': '向左滚动附件', 'attachment.scrollRight': '向右滚动附件',
  'file.label': '文件', 'file.pending': '文件', 'file.remove': '移除 {name}', 'file.uploading': '正在上传',
  'file.uploadFailed': '上传失败', 'file.retry': '重试 {name}', 'image.pending': '图片', 'image.original': '原图',
  'image.preview': '图片预览', 'image.closePreview': '关闭预览', 'image.openOriginal': '查看原图', 'image.remove': '移除 {name}',
};

export function createComposerClient(host, archive) {
  const clients = host.load({
    goal: goalClientDigest,
    attachment: 'e7b05941d172c5096a34be7a90a119b52c53dcb6669d4e0a18f6b1177293e254',
    plan: '0b283b605a9313d40a04fc051fcbcc24cdbbfa6f68b6e67ebf5d4376cde1f3b9',
  });
  const slots = createSlots([goalSeat, attachmentSeat, planSeat, 'conversation.user.text.node', 'main']);
  const locale = createLocale({ fallback: attachmentLabels });
  clients.get('goal').apply({ slots, locale, effect: run => run(),
    uiConversation: { events: { register: ignore }, userText: { register: ignore } } });
  const fileDrag = { read: ignore, actions: {} };
  clients.get('attachment').apply({ slots, fileDrag });
  clients.get('plan').apply({
    slots, locale, effect: run => run(), uiConversation: { events: { register: ignore } },
    resources: { register: ignore }, sidebarRightTabs: { register: ignore },
    remote: { commands: { execute(_session, command) {
      const view = host.current;
      if (!view || command !== '/plan off') return { ok: false, error: { code: 'unavailable', message: '无法退出计划模式' } };
      return new Promise(resolve => {
        const receipt = ++view.receipt;
        view.replies.set(receipt, resolve);
        host.emit(view, 'planExit', { receipt });
      });
    } } },
  });
  const goal = slots.get(goalSeat, 'goal');
  const attachment = slots.get(attachmentSeat);
  const plan = slots.get(planSeat);
  const goalText = locale.bind(goal.descriptor.locale);
  const attachmentText = locale.bind(attachment.descriptor.locale);
  const attachmentServices = attachment.descriptor.inject();
  const { jsx } = host;
  const work = registerWorkDocks(host, slots, archive, inputBarComponents(host));
  const InputBar = registerInputBar(host, slots.get('conversation.composer.bar'), work.locale);

  function Composer({ view }) {
    const { goal: current, attachments, uploads, canAcceptDrop, todos = [], queue, plan: planStatus, planLocked, bar } = React.useSyncExternalStore(
      view.state.subscribe, view.state.getSnapshot,
    );
    const add = React.useCallback(files => {
      view.dropped = files.map(file => file.nativeIndex);
      return null;
    }, [view]);
    const action = (operation, objective) => new Promise(resolve => {
      const receipt = ++view.receipt;
      view.replies.set(receipt, resolve);
      host.emit(view, 'goal', { receipt, action: { operation, objective,
        target: { id: current.id, revision: current.revision } } });
    });
    const renderAttachmentElement = (props = {}) => jsx(attachment.component, {
      ...attachmentServices, attachments, uploads, canAcceptDrop, onAddFiles: add, t: attachmentText,
      useDocumentPortal: () => host.DocumentPortal,
      uploadFailureText: reason => reason,
      onRemoveAttachment: id => host.emit(view, 'remove', { id }),
      onRetryFile: id => host.emit(view, 'retry', { id }),
      ...props,
    });
    const renderAttachments = (props = {}) => jsx('div', {
      'data-dshr-seat': 'attachments',
      children: renderAttachmentElement(props),
    });
    const renderPlan = (props = {}) => jsx('div', { 'data-dshr-seat': 'plan', children: planStatus && jsx(plan.component, {
      ...plan.descriptor.inject(view.session), useProjection: () => planStatus, locked: planLocked || props.locked,
      t: locale.bind(plan.descriptor.locale),
    }) });
    return jsx('div', { children: [
      jsx('div', { 'data-dshr-seat': 'draft-decorations',
        children: view.decorations }, 'draft-decorations'),
      jsx('div', { 'data-dshr-seat': 'goal', children: current && jsx(goal.component, {
        useProjection: () => ({ goal: current }), useGoalActivation: select => select(current),
        onEdit: objective => action('edit', objective), onPause: () => action('pause'),
        onResume: () => action('resume'), onClear: () => action('clear'), t: goalText,
      }) }, 'goal'),
      jsx('div', { 'data-dshr-seat': 'todos', children: jsx(work.Todo, { rows: todos }) }, 'todos'),
      jsx('div', { 'data-dshr-seat': 'queue', children: queue && jsx(work.Queue, { view, snapshot: queue }) }, 'queue'),
      bar ? jsx('div', { 'data-dshr-seat': 'input-bar', style: { fullWidth: true }, children: jsx(InputBar, {
        view, snapshot: { ...bar, plan: planStatus }, attachments, uploads, addFiles: add,
        renderAttachments: props => renderAttachmentElement(props),
        renderPlan: props => planStatus ? renderPlan(props) : null,
      }) }, 'input-bar') : jsx(React.Fragment, { children: [renderAttachments(), renderPlan()] }, 'fallback'),
    ] });
  }

  return { receive(message) {
    if (message.kind === 'hide') return host.close();
    if (message.kind === 'show') {
      const view = host.open(message, { state: createSnapshotStore(message.snapshot), receipt: 0, replies: new Map() });
      view.updateDecorations = draftDecorations(host, work.draftInput, view);
      view.decorations = view.updateDecorations(message.snapshot.draftDecorations ?? message.snapshot.draftReferences ?? []);
      view.disposers.push(() => {
        for (const resolve of view.replies.values()) {
          resolve({ ok: false, error: { code: 'unavailable', message: '会话已切换' } });
        }
        view.replies.clear();
      });
      host.mount(view, jsx(Composer, { view }));
      return;
    }
    const view = host.current;
    if (view?.serial !== message.serial) return;
    if (message.kind === 'update') {
      view.decorations = view.updateDecorations(message.snapshot.draftDecorations ?? message.snapshot.draftReferences ?? []);
      view.state.set(message.snapshot);
    } else if (message.kind === 'goalResult' || message.kind === 'queueResult' || message.kind === 'planExitResult') {
      const resolve = view.replies.get(message.receipt);
      view.replies.delete(message.receipt);
      resolve?.(message.result);
    } else if (message.kind === 'fileDrag' && message.phase === 'drop') {
      view.dropped = [];
      host.dispatch(view, message);
      host.emit(view, 'dropResult', { token: message.token, indices: view.dropped });
    } else {
      host.dispatch(view, message);
    }
  } };
}
